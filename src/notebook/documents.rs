use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::LazyLock;

use pdf_extract::{Document, PlainTextOutput, output_doc_page};
use quick_xml::Reader;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::Event;
use regex::Regex;
use thiserror::Error;
use zip::ZipArchive;

use super::ai::{AiClient, AiError, AiProviders, AiRequest, MAX_INLINE_BYTES, Message, Part, Stop};
use crate::config::notebook::{NotebookConfig, NotebookUploadsConfig};

const TRANSCRIBE_PROMPT: &str = "Salin seluruh isi dokumen ini menjadi teks polos dalam bahasa aslinya, tanpa merangkum dan tanpa menambah komentar.\n\
    Tulis penanda [[HALAMAN n]] pada baris tersendiri di awal setiap halaman (n dimulai dari 1).\n\
    Pertahankan judul, daftar, dan urutan isi. Ubah tabel menjadi baris teks dengan pemisah \" | \".\n\
    Gambar, diagram, atau grafik dijelaskan singkat dalam tanda kurung siku, misalnya [Diagram: alur normalisasi 1NF ke 3NF].";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceType {
    Pdf,
    Docx,
    Pptx,
    Image,
    Text,
}

impl SourceType {
    pub fn detect(mime: &str, filename: &str) -> Option<Self> {
        let mime = canonical_mime(mime);
        let extension = Path::new(filename)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if mime == "application/pdf" || extension == "pdf" {
            Some(Self::Pdf)
        } else if mime == "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            || extension == "docx"
        {
            Some(Self::Docx)
        } else if mime
            == "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            || extension == "pptx"
        {
            Some(Self::Pptx)
        } else if matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp") {
            Some(Self::Image)
        } else if mime.starts_with("text/") || matches!(extension.as_str(), "txt" | "md" | "csv") {
            Some(Self::Text)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePage {
    pub page: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRead {
    pub pages: Vec<SourcePage>,
    pub truncated: bool,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SourceError {
    #[error("Format berkas ini belum bisa dibaca Notebook.")]
    UnsupportedFormat,
    #[error("Berkas tidak bisa dibuka. Pastikan formatnya DOCX atau PPTX.")]
    InvalidArchive,
    #[error("Isi dokumen tidak ditemukan. Berkas mungkin rusak.")]
    MissingDocument,
    #[error("Isi dokumen tidak bisa dibaca. Berkas mungkin rusak.")]
    InvalidDocument,
    #[error(
        "Isi dokumen ini terlalu besar untuk dibaca Notebook. Pecah dokumennya menjadi beberapa berkas."
    )]
    ArchiveTooLarge,
    #[error(
        "Gambar ini terlalu besar untuk dibaca model AI (maks. {0} MB). Perkecil atau kompres gambarnya, lalu unggah lagi."
    )]
    ImageTooLarge(String),
    #[error("Berkas terlalu besar untuk dibaca Notebook (maks. {0} MB).")]
    PdfTooLarge(String),
    #[error(
        "Berkas ini terlalu panjang untuk dibaca sekaligus. Pecah PDF-nya menjadi beberapa bagian, lalu unggah lagi."
    )]
    TranscriptionTooLong,
    #[error(
        "Model AI tidak bisa membaca berkas ini. Pastikan berkasnya tidak rusak atau terkunci kata sandi."
    )]
    TranscriptionRejected,
    #[error(transparent)]
    Ai(#[from] AiError),
}

pub struct SourceReader {
    ai: AiClient,
    uploads: NotebookUploadsConfig,
    ingest_budget: u64,
}

impl SourceReader {
    pub fn new(config: &NotebookConfig, providers: &AiProviders) -> Self {
        Self {
            ai: providers.ingest().clone(),
            uploads: config.uploads.clone(),
            ingest_budget: providers.ingest_budget,
        }
    }

    pub async fn model_is_usable(&self) -> bool {
        self.ai.is_usable().await
    }

    pub fn model_label(&self) -> &str {
        self.ai.label()
    }

    pub fn needs_model(&self, mime: &str, filename: &str, contents: Option<&[u8]>) -> bool {
        match SourceType::detect(mime, filename) {
            Some(SourceType::Image) => true,
            Some(SourceType::Pdf) => contents.and_then(|data| self.local_pdf(data)).is_none(),
            _ => false,
        }
    }

    pub fn unreadable(&self, contents: &[u8], mime: &str, filename: &str) -> Option<SourceError> {
        let capabilities = self.ai.capabilities();
        match SourceType::detect(mime, filename) {
            Some(SourceType::Image) if !capabilities.image_input => {
                Some(AiError::UnsupportedInput.into())
            }
            Some(SourceType::Image) => self
                .check_inline_size(contents, &canonical_mime(mime))
                .err(),
            Some(SourceType::Pdf)
                if !capabilities.pdf_input && self.local_pdf(contents).is_none() =>
            {
                Some(AiError::UnsupportedInput.into())
            }
            _ => None,
        }
    }

    pub async fn read(
        &self,
        contents: &[u8],
        mime: &str,
        filename: &str,
    ) -> Result<SourceRead, SourceError> {
        let limit = self.uploads.max_unzipped_bytes.max(1);
        let pages = match SourceType::detect(mime, filename) {
            Some(SourceType::Docx) => read_docx(contents, limit)?,
            Some(SourceType::Pptx) => read_pptx(contents, limit)?,
            Some(SourceType::Text) => vec![SourcePage {
                page: None,
                text: normalize(&String::from_utf8_lossy(contents)),
            }],
            Some(SourceType::Pdf) => match self.local_pdf(contents) {
                Some(pages) => pages,
                None => return self.transcribe(contents, "application/pdf").await,
            },
            Some(SourceType::Image) => {
                return self.transcribe(contents, &canonical_mime(mime)).await;
            }
            None => return Err(SourceError::UnsupportedFormat),
        };
        Ok(SourceRead {
            pages,
            truncated: false,
        })
    }

    fn local_pdf(&self, contents: &[u8]) -> Option<Vec<SourcePage>> {
        if !self.uploads.pdf_text_layer && self.ai.capabilities().pdf_input {
            return None;
        }
        // pdf-extract can panic on malformed page resources; treat these like a missing text layer.
        let pages = std::panic::catch_unwind(|| extract_pdf(contents)).ok()??;
        has_readable_text(&pages).then(|| {
            pages
                .into_iter()
                .filter(|page| !page.text.is_empty())
                .collect()
        })
    }

    fn check_inline_size(&self, contents: &[u8], mime: &str) -> Result<(), SourceError> {
        let max = MAX_INLINE_BYTES.min(self.ai.capabilities().max_bytes_for(mime));
        if contents.len() <= max {
            return Ok(());
        }
        let limit = format!("{:.2}", max as f64 / (1024.0 * 1024.0))
            .trim_end_matches('0')
            .trim_end_matches('.')
            .replace('.', ",");
        Err(if mime.starts_with("image/") {
            SourceError::ImageTooLarge(limit)
        } else {
            SourceError::PdfTooLarge(limit)
        })
    }

    async fn transcribe(&self, contents: &[u8], mime: &str) -> Result<SourceRead, SourceError> {
        if !self.ai.capabilities().accepts(mime) {
            return Err(AiError::UnsupportedInput.into());
        }
        self.check_inline_size(contents, mime)?;
        let budget = self.ingest_budget.max(30);
        let result = self
            .ai
            .generate(&AiRequest {
                messages: vec![Message::user(vec![
                    Part::File {
                        mime: mime.into(),
                        bytes: contents.to_vec(),
                    },
                    Part::Text(TRANSCRIBE_PROMPT.into()),
                ])],
                max_output_tokens: Some(65536),
                temperature: Some(0.0),
                budget_seconds: Some(budget),
                attempt_timeout_seconds: Some(budget),
                keep_blocked_text: true,
                ..AiRequest::default()
            })
            .await
            .map_err(|error| match error {
                AiError::TimedOut | AiError::OutputExhausted => SourceError::TranscriptionTooLong,
                AiError::Rejected => SourceError::TranscriptionRejected,
                error => SourceError::Ai(error),
            })?;
        Ok(SourceRead {
            pages: split_pages(&result.text),
            truncated: result.truncated || result.stop == Stop::Blocked,
        })
    }
}

fn canonical_mime(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn normalize(text: &str) -> String {
    static HORIZONTAL_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+").unwrap());
    static NEWLINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = HORIZONTAL_SPACE.replace_all(&text, " ");
    NEWLINES.replace_all(&text, "\n\n").trim().to_owned()
}

fn split_pages(text: &str) -> Vec<SourcePage> {
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\[\[\s*HALAMAN\s+([0-9]{1,4})\s*\]\]").unwrap());
    let mut pages = Vec::new();
    let mut current = None;
    let mut start = 0;
    let mut push = |page, content: &str| {
        let text = normalize(content);
        if !text.is_empty() {
            pages.push(SourcePage { page, text });
        }
    };
    for marker in MARKER.captures_iter(text) {
        let matched = marker.get(0).unwrap();
        push(current, &text[start..matched.start()]);
        current = marker[1].parse().ok();
        start = matched.end();
    }
    push(current, &text[start..]);
    pages
}

fn extract_pdf(contents: &[u8]) -> Option<Vec<SourcePage>> {
    let document = Document::load_mem(contents).ok()?;
    if document.is_encrypted() {
        return None;
    }
    let page_numbers: Vec<_> = document.get_pages().into_keys().collect();
    // The layout extractor can infer spaces where the underlying text has none.
    if let Ok(layer) = document.extract_text(&page_numbers)
        && lost_word_spaces(std::iter::once(layer.as_str()))
    {
        return None;
    }
    page_numbers
        .into_iter()
        .map(|page| {
            let mut text = String::new();
            output_doc_page(&document, &mut PlainTextOutput::new(&mut text), page).ok()?;
            Some(SourcePage {
                page: Some(page),
                text: normalize(&text),
            })
        })
        .collect()
}

fn has_readable_text(pages: &[SourcePage]) -> bool {
    static LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").unwrap());
    let mut letters = 0;
    let mut readable = 0;
    let mut garbled = 0;
    let mut characters = 0;
    for page in pages {
        let count = LETTERS.find_iter(&page.text).count();
        letters += count;
        readable += usize::from(count >= 20);
        characters += page.text.chars().count();
        garbled += page
            .text
            .chars()
            .filter(|&ch| {
                matches!(ch, '\u{fffd}' | '\u{e000}'..='\u{f8ff}')
                    || (ch.is_control() && !matches!(ch, '\n' | '\t'))
            })
            .count();
    }
    letters >= 100
        && readable * 2 >= pages.len()
        && garbled * 10 <= characters
        && !lost_word_spaces(pages.iter().map(|page| page.text.as_str()))
}

fn lost_word_spaces<'a>(pages: impl IntoIterator<Item = &'a str>) -> bool {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{L}").unwrap());
    static RUN_TOGETHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{L}{26,}").unwrap());
    let mut words = 0;
    let mut run_together = 0;
    for word in pages
        .into_iter()
        .flat_map(str::split_whitespace)
        .filter(|word| WORD.is_match(word))
    {
        words += 1;
        run_together += usize::from(RUN_TOGETHER.is_match(word));
    }
    run_together * 20 > words
}

fn read_docx(data: &[u8], mut limit: u64) -> Result<Vec<SourcePage>, SourceError> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| SourceError::InvalidArchive)?;
    let entry = zip
        .by_name("word/document.xml")
        .map_err(|error| match error {
            zip::result::ZipError::FileNotFound => SourceError::MissingDocument,
            _ => SourceError::InvalidDocument,
        })?;
    let xml = read_xml(entry, &mut limit)?;
    let text = paragraphs(&xml, b"w:p", b"w:t")?;
    Ok(vec![SourcePage { page: None, text }])
}

fn read_pptx(data: &[u8], mut limit: u64) -> Result<Vec<SourcePage>, SourceError> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| SourceError::InvalidArchive)?;
    let mut slides = Vec::new();
    let mut declared = 0u64;
    for index in 0..zip.len() {
        let entry = zip
            .by_index_raw(index)
            .map_err(|_| SourceError::InvalidDocument)?;
        if let Some(number) = entry
            .name()
            .strip_prefix("ppt/slides/slide")
            .and_then(|name| name.strip_suffix(".xml"))
            .filter(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|number| number.parse::<u32>().ok())
        {
            declared = declared.saturating_add(entry.size());
            if declared > limit {
                return Err(SourceError::ArchiveTooLarge);
            }
            slides.push((number, index));
        }
    }
    slides.sort_unstable();
    let mut pages = Vec::new();
    for (number, index) in slides {
        let entry = zip
            .by_index(index)
            .map_err(|_| SourceError::InvalidDocument)?;
        let xml = read_xml(entry, &mut limit)?;
        let text = paragraphs(&xml, b"a:p", b"a:t")?;
        if !text.is_empty() {
            pages.push(SourcePage {
                page: Some(number),
                text,
            });
        }
    }
    Ok(pages)
}

fn read_xml(
    entry: zip::read::ZipFile<'_, impl Read>,
    limit: &mut u64,
) -> Result<Vec<u8>, SourceError> {
    if entry.size() > *limit {
        return Err(SourceError::ArchiveTooLarge);
    }
    let mut bytes = Vec::new();
    entry
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| SourceError::InvalidDocument)?;
    *limit = limit
        .checked_sub(bytes.len() as u64)
        .ok_or(SourceError::ArchiveTooLarge)?;
    Ok(bytes)
}

fn paragraphs(xml: &[u8], paragraph: &[u8], text_run: &[u8]) -> Result<String, SourceError> {
    let mut reader = Reader::from_reader(xml);
    let mut depth = 0;
    let mut in_text = false;
    let mut text = String::new();
    let mut lines = Vec::new();
    let mut end_line = |text: &mut String| {
        if !text.trim().is_empty() {
            lines.push(text.trim().to_owned());
        }
        text.clear();
    };
    loop {
        match reader
            .read_event()
            .map_err(|_| SourceError::InvalidDocument)?
        {
            Event::Start(event) if event.name().as_ref() == paragraph => {
                end_line(&mut text);
                depth += 1;
            }
            Event::End(event) if event.name().as_ref() == paragraph => {
                end_line(&mut text);
                depth -= 1;
            }
            Event::Start(event) if depth > 0 && event.name().as_ref() == text_run => in_text = true,
            Event::End(event) if event.name().as_ref() == text_run => in_text = false,
            Event::Text(event) if in_text => text.push_str(
                &event
                    .xml_content()
                    .map_err(|_| SourceError::InvalidDocument)?,
            ),
            Event::CData(event) if in_text => text.push_str(
                &event
                    .xml_content()
                    .map_err(|_| SourceError::InvalidDocument)?,
            ),
            Event::GeneralRef(reference) if in_text => {
                if let Some(ch) = reference
                    .resolve_char_ref()
                    .map_err(|_| SourceError::InvalidDocument)?
                {
                    text.push(ch);
                } else {
                    let name = reference
                        .decode()
                        .map_err(|_| SourceError::InvalidDocument)?;
                    text.push_str(resolve_xml_entity(&name).ok_or(SourceError::InvalidDocument)?);
                }
            }
            Event::Eof if depth != 0 => return Err(SourceError::InvalidDocument),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(normalize(&lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::paragraphs;

    #[test]
    fn docx_text_box_paragraphs_stay_separate_in_document_order() {
        let xml = br#"
            <w:p>
                <w:r><w:t>Before</w:t></w:r>
                <w:r><w:pict><w:txbxContent>
                    <w:p><w:r><w:t>First</w:t></w:r></w:p>
                    <w:p><w:r><w:t>Second</w:t></w:r><w:r><w:t> line</w:t></w:r></w:p>
                </w:txbxContent></w:pict></w:r>
                <w:r><w:t>After</w:t></w:r>
            </w:p>
        "#;
        assert_eq!(
            paragraphs(xml, b"w:p", b"w:t").unwrap(),
            "Before\nFirst\nSecond line\nAfter"
        );
    }
}
