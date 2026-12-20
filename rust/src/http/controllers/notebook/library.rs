use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use jiff::{ToSpan, tz::TimeZone};
use laravel::db::{self, Values, values};
use laravel::{Result, cache};
use regex::Regex;
use serde_json::{Value, json};

use crate::config::notebook::NotebookConfig;
use crate::models::{Notebook, NotebookSource};
use crate::notebook::ai::{AiClient, AiError, AiRequest, Message, Part, StructuredOutput};
use crate::notebook::documents::SourcePage;

use super::settings::OwnerSettings;

const SOURCE_TABLE: &str = "notebook_sources";
const SUMMARY_PROMPT: &str = "Tulis ringkasan sumber ini dalam 2–3 kalimat bahasa Indonesia, lalu satu baris \"Topik: \" berisi 3–6 topik utama dipisah koma.\nJangan memakai Markdown.";
const GUIDE_PROMPT: &str = "Teks di atas bisa berupa cuplikan awal, tengah, dan akhir sebuah sumber kuliah (bagian yang dilewati ditandai […]). Isi:\n- summary: ringkasan sumber dalam 2–3 kalimat bahasa Indonesia, tanpa Markdown.\n- topics: 3–6 topik utama sumber, masing-masing 1–4 kata.\n- questions: tepat 3 pertanyaan pemahaman yang bisa diajukan mahasiswa untuk memahami sumber ini, misalnya \"Mengapa …?\", \"Apa beda … dan …?\", atau \"Bagaimana contoh …?\". Setiap pertanyaan diakhiri tanda tanya.\nPertanyaan itu untuk memahami materi, bukan perintah mengerjakan tugas: jangan memakai kata seperti \"kerjakan\", \"buatkan\", \"jawabkan\", atau \"selesaikan\", dan jangan meminta jawaban soal atau tugas.";
static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n").unwrap());
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]\s+").unwrap());
static TOPIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t*_]*Topik[ \t*_]*:[ \t*_]*(.+)$").unwrap());
static TASK_QUESTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(kerja(kan|in)|buat(kan|in)|jawab(kan|in|lah)|selesai(kan|in)|contekan|kunci\s+jawaban|jawaban\s+lengkap|(tulis|buat|susun|jawab|isi|beri|berikan)(kan|in|lah)?\s+(\p{L}+\s+){0,2}(jawaban|esai|essay|makalah|laporan|soal|tugas|kuis|ujian|lembar|skripsi|paper|artikel))\b").unwrap()
});

pub(super) fn limits() -> NotebookConfig {
    laravel::config().section::<NotebookConfig>().clone()
}

pub(super) fn today() -> jiff::civil::Date {
    laravel::now()
        .timestamp()
        .to_zoned_datetime(TimeZone::fixed(jiff::tz::offset(7)))
        .date()
}

pub(super) fn source_limit(notebook: &Notebook) -> usize {
    let limits = &limits().limits;
    if notebook.kind == Notebook::KIND_COURSE {
        limits.max_course_sources
    } else {
        limits.max_sources
    }
    .max(1)
}

pub(super) async fn spend_read(owner: &str, automatic: bool) -> Result<Option<String>> {
    let key = format!("notebook-reads:{owner}:{}", today());
    let spent = cache::lock(&format!("{key}:lock"), 5.seconds())?
        .block(5.seconds())
        .get(|| async {
            let used = cache::get::<u32>(&key).await?.unwrap_or_default();
            let limits = limits().limits;
            let daily = limits.daily_source_reads.max(1);
            let reserved = if automatic {
                limits.reserved_source_reads.min(daily / 2)
            } else {
                0
            };
            if used >= daily - reserved {
                return Ok(false);
            }
            cache::increment_or_add(&key, 1, Duration::from_secs(86_400)).await?;
            Ok(true)
        })
        .await?;
    Ok(spent.then_some(key))
}

pub(super) async fn insert_source(notebook: i64, fields: Values) -> Result<i64> {
    let id = db::table(SOURCE_TABLE)
        .insert_get_id(fields.set("notebook_id", notebook), "id")
        .await?;
    if let Some(mut ids) = Notebook::find(notebook)
        .await?
        .and_then(|notebook| notebook.context_source_ids)
        .and_then(|ids| ids.as_array().cloned())
        && !ids.iter().any(|value| super::integer(value) == Some(id))
    {
        ids.push(json!(id));
        db::table("notebooks")
            .filter(Notebook::id.eq(notebook))
            .update(
                values! {"context_source_ids":json!(ids),"updated_at":laravel::now().timestamp()},
            )
            .await?;
    }
    Ok(id)
}

pub(super) async fn add_text(
    notebook: &Notebook,
    title: &str,
    text: &str,
) -> Result<NotebookSource> {
    let settings = OwnerSettings::load(&notebook.owner_hash).await?;
    let providers = settings.providers().ok();
    let provider = providers
        .as_ref()
        .map(|providers| providers.chat())
        .filter(|provider| provider.is_usable());
    let summarize = if let Some(provider) = provider
        && settings.processors()?.granted(&notebook.owner_hash).await?
        && spend_read(&notebook.owner_hash, false).await?.is_some()
    {
        Some((&settings, provider))
    } else {
        None
    };
    let now = laravel::now().timestamp();
    let id = insert_source(notebook.id, values! {
        "kind":NotebookSource::KIND_TEXT, "mime":"text/plain",
        "title":title.chars().take(255).collect::<String>(), "status":NotebookSource::STATUS_PROCESSING,
        "requested_at":now, "created_at":now, "updated_at":now,
    }).await?;
    index(
        notebook.id,
        id,
        vec![SourcePage {
            page: None,
            text: text.to_owned(),
        }],
        false,
        summarize,
    )
    .await?;
    NotebookSource::find(id)
        .await?
        .ok_or_else(|| laravel::abort(404))
}

pub(super) async fn index(
    notebook: i64,
    source: i64,
    pages: Vec<SourcePage>,
    mut truncated: bool,
    summarize: Option<(&OwnerSettings, &AiClient)>,
) -> Result<()> {
    let mut chunks = Vec::new();
    let mut total = 0;
    let limits = &limits().limits;
    'pages: for page in pages {
        for text in split(&page.text, limits.chunk_chars.max(400)) {
            let length = text.chars().count();
            if total + length > limits.max_text_chars.max(1000) {
                truncated = true;
                break 'pages;
            }
            total += length;
            chunks.push((page.page, text));
        }
    }
    if chunks.is_empty() {
        db::table(SOURCE_TABLE).filter(NotebookSource::id.eq(source)).update(values! {
            "status":NotebookSource::STATUS_FAILED, "error":"Tidak ada teks yang bisa dibaca dari sumber ini.",
            "updated_at":laravel::now().timestamp(),
        }).await?;
        return Ok(());
    }
    let guide = if let Some((settings, client)) = summarize {
        guide(settings, client, &chunks).await
    } else {
        Guide::default()
    };
    let page_count = chunks
        .iter()
        .filter_map(|(page, _)| *page)
        .filter(|page| *page > 0)
        .max();
    db::transaction(async |_| {
        let table = db::table("notebook_chunks");
        table.filter(crate::models::NotebookChunk::notebook_source_id.eq(source)).delete().await?;
        for (group, chunk_group) in chunks.chunks(100).enumerate() {
            let rows = chunk_group.iter().enumerate().map(|(i, (page, text))| values! {
                "notebook_id":notebook, "notebook_source_id":source, "position":(group * 100 + i) as i64,
                "page":page.map(i64::from), "content":text,
            }).collect::<Vec<_>>();
            db::table("notebook_chunks").insert(rows).await?;
        }
        db::table(SOURCE_TABLE).filter(NotebookSource::id.eq(source)).update(values! {
            "status":NotebookSource::STATUS_READY, "error":Option::<String>::None,
            "char_count":total as i64, "page_count":page_count.map(i64::from), "truncated":truncated,
            "summary":guide.summary, "topics":guide.topics, "suggested_questions":guide.questions,
            "updated_at":laravel::now().timestamp(),
        }).await?;
        Ok::<_, laravel::Error>(())
    }).await
}

fn split(text: &str, limit: usize) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    for paragraph in PARAGRAPH
        .split(text.trim())
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        let pieces = if paragraph.chars().count() > limit {
            hard_split(paragraph, limit)
        } else {
            vec![paragraph.to_owned()]
        };
        for piece in pieces {
            append(&mut result, &mut current, &piece, "\n\n", limit);
        }
    }
    if !current.is_empty() {
        result.push(current);
    }
    result
}

fn hard_split(text: &str, limit: usize) -> Vec<String> {
    let mut start = 0;
    let sentences = SENTENCE
        .find_iter(text)
        .map(|boundary| {
            let sentence = &text[start..boundary.start() + 1];
            start = boundary.end();
            sentence
        })
        .collect::<Vec<_>>();
    let mut result = Vec::new();
    let mut current = String::new();
    for mut sentence in sentences.into_iter().chain([&text[start..]]) {
        while let Some((i, _)) = sentence.char_indices().nth(limit) {
            let (piece, rest) = sentence.split_at(i);
            result.push(piece.to_owned());
            sentence = rest;
        }
        append(&mut result, &mut current, sentence, " ", limit);
    }
    if !current.is_empty() {
        result.push(current);
    }
    result
}

fn append(
    result: &mut Vec<String>,
    current: &mut String,
    piece: &str,
    separator: &str,
    limit: usize,
) {
    if !current.is_empty()
        && current.chars().count() + piece.chars().count() + separator.len() > limit
    {
        result.push(std::mem::take(current));
    }
    if !current.is_empty() {
        current.push_str(separator);
    }
    current.push_str(piece);
}

#[derive(Default)]
struct Guide {
    summary: Option<String>,
    topics: Option<Value>,
    questions: Option<Value>,
}

async fn guide(
    settings: &OwnerSettings,
    client: &AiClient,
    chunks: &[(Option<u32>, String)],
) -> Guide {
    let input = summary_input(chunks);
    if client.capabilities().structured_output != StructuredOutput::None {
        let schema = json!({
            "type":"object","additionalProperties":false,"required":["summary","topics","questions"],
            "properties":{
                "summary":{"type":"string","description":"Ringkasan 2–3 kalimat."},
                "topics":{"type":"array","items":{"type":"string"},"description":"3–6 topik utama."},
                "questions":{"type":"array","items":{"type":"string"},"description":"3 pertanyaan pemahaman."},
            },
        });
        match settings
            .generate(client, &guide_request(&input, GUIDE_PROMPT, Some(schema)))
            .await
        {
            Ok(answer) => {
                let text = answer.text.trim();
                let data = serde_json::from_str::<Value>(text).ok().or_else(|| {
                    let start = text.find('{')?;
                    let end = text.rfind('}')?;
                    text.get(start..=end)
                        .and_then(|text| serde_json::from_str(text).ok())
                });
                if let Some(data) = data
                    && let Some(summary) = data["summary"]
                        .as_str()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                {
                    return Guide {
                        summary: Some(fit_summary(summary, false)),
                        topics: topics(strings(&data["topics"])),
                        questions: questions(strings(&data["questions"])),
                    };
                }
                if !text.starts_with(['{', '`']) {
                    return plain_guide(text, answer.truncated);
                }
            }
            Err(AiError::Rejected) => {}
            Err(_) => return Guide::default(),
        }
    }
    match settings
        .generate(client, &guide_request(&input, SUMMARY_PROMPT, None))
        .await
    {
        Ok(answer) => plain_guide(&answer.text, answer.truncated),
        Err(_) => Guide::default(),
    }
}

fn guide_request(input: &str, prompt: &str, schema: Option<Value>) -> AiRequest {
    AiRequest {
        messages: vec![Message::user(vec![Part::Text(format!(
            "{input}\n\n---\n{prompt}"
        ))])],
        temperature: Some(0.2),
        max_output_tokens: Some(2048),
        json_schema: schema,
        ..Default::default()
    }
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn topics(inputs: impl Iterator<Item = impl AsRef<str>>) -> Option<Value> {
    let mut seen = HashSet::new();
    let values = inputs
        .map(|value| {
            value
                .as_ref()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .map(|value| {
            value
                .trim_matches([' ', '.', '*', '_', '"', '\''])
                .to_owned()
        })
        .filter(|value| {
            !value.is_empty() && value.chars().count() <= 60 && seen.insert(value.to_lowercase())
        })
        .take(6)
        .collect::<Vec<_>>();
    (!values.is_empty()).then(|| json!(values))
}

fn questions(inputs: impl Iterator<Item = impl AsRef<str>>) -> Option<Value> {
    let mut seen = HashSet::new();
    let values = inputs
        .map(|value| {
            value
                .as_ref()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|value| {
            value.ends_with('?')
                && value.chars().count() <= 200
                && !TASK_QUESTION.is_match(value)
                && seen.insert(value.clone())
        })
        .take(3)
        .collect::<Vec<_>>();
    (!values.is_empty()).then(|| json!(values))
}

fn plain_guide(text: &str, truncated: bool) -> Guide {
    let mut summary = text.to_owned();
    let topics = TOPIC.captures(text).and_then(|captures| {
        let topics = topics(captures[1].split([',', ';']))?;
        summary = text.replace(&captures[0], "");
        Some(topics)
    });
    let summary = summary.trim();
    if summary.is_empty() {
        return Guide::default();
    }
    Guide {
        summary: Some(fit_summary(summary, truncated)),
        topics,
        questions: None,
    }
}

fn fit_summary(text: &str, truncated: bool) -> String {
    let note = if truncated {
        "\n(Ringkasan terpotong karena terlalu panjang.)"
    } else {
        ""
    };
    let room = 1000 - note.chars().count();
    if let Some((i, _)) = text.char_indices().nth(room) {
        let (limit, _) = text[..i].char_indices().next_back().unwrap();
        format!("{}…{note}", text[..limit].trim_end())
    } else {
        format!("{text}{note}")
    }
}

fn summary_input(chunks: &[(Option<u32>, String)]) -> String {
    const LIMIT: usize = 12_000;
    const GAP: &str = "\n\n[…]\n\n";
    let full = chunks
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    if full.chars().count() <= LIMIT {
        return full;
    }
    let mut picked = BTreeMap::new();
    let count = chunks.len();
    for (start, forward) in [(0, true), (count / 2, true), (count - 1, false)] {
        let mut room = (LIMIT - 2 * GAP.chars().count()) / 3;
        let mut index = Some(start);
        while let Some(i) = index.filter(|i| *i < count && room > 0 && !picked.contains_key(i)) {
            let text = &chunks[i].1;
            let piece = if forward {
                text.chars().take(room).collect::<String>()
            } else {
                text.chars()
                    .skip(text.chars().count().saturating_sub(room))
                    .collect()
            };
            room = room.saturating_sub(piece.chars().count() + 2);
            picked.insert(i, piece);
            index = if forward {
                Some(i + 1)
            } else {
                i.checked_sub(1)
            };
        }
    }
    let mut previous = None;
    let mut result = String::new();
    for (i, text) in picked {
        if let Some(previous) = previous {
            result.push_str(if i == previous + 1 { "\n\n" } else { GAP });
        }
        result.push_str(&text);
        previous = Some(i);
    }
    result.chars().take(LIMIT).collect()
}
