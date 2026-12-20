use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use chrono::NaiveDate;
use percent_encoding::percent_decode_str;
use scraper::{CaseSensitivity, ElementRef, Html};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use url::Url;

use crate::config::portal::PortalConfig;

use super::common::{
    campus_file_path, cell_text, decode_cloudflare_email, first, main_content, normalize, re,
    row_cells, table_rows, timestamp, valid_email,
};
use super::dates::{date_matches, iso_date, today_wib};
use super::portal_context::notice;
use super::{ExtractionError, ensure_not_login};

pub const PER_PAGE: u64 = 3;

const DROPPED: &[&str] = &[
    "script", "style", "noscript", "template", "iframe", "object", "embed", "applet", "form",
    "input", "button", "select", "option", "textarea", "svg", "math", "head", "title", "meta",
    "link", "base", "frame", "frameset", "canvas", "audio", "video", "source", "track", "map",
    "area", "hr",
];
const ALLOWED: &[&str] = &[
    "p", "b", "strong", "i", "em", "ul", "ol", "li", "table", "tr", "td", "th",
];
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "table",
    "tbody",
    "thead",
    "tfoot",
    "tr",
    "blockquote",
    "section",
    "article",
    "center",
    "pre",
    "dl",
    "dt",
    "dd",
    "address",
    "figure",
    "header",
    "footer",
    "main",
    "aside",
    "nav",
    "marquee",
];

pub fn extract(html: &str, page: i64, config: &PortalConfig) -> Result<Value, ExtractionError> {
    parse_at(html, page, &config.base_url, today_wib())
}

pub fn parse_at(
    html: &str,
    page: i64,
    campus_base: &str,
    today: NaiveDate,
) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    let page = page.max(1) as u64;
    let document = Html::parse_document(html);
    let content = main_content(&document);
    let mut cells = Vec::new();
    collect_cells(content, is_list(content), &mut cells);
    let paging_node = first(content, "div.paging");
    if cells.is_empty() && paging_node.is_none() && first(content, "div.table-full-width").is_none()
    {
        return Err(ExtractionError::MissingAnnouncementList);
    }
    let mut items: Vec<_> = cells
        .iter()
        .filter_map(|cell| parse_cell(cell, campus_base, today))
        .collect();
    with_stable_ids(&mut items);
    let paging = paging(paging_node, page, items.len() as u64, campus_base);
    if paging["out_of_range"] == true {
        items.clear();
    }
    Ok(json!({
        "items": items,
        "paging": paging,
        "notice": notice(first(content, ".card .header").unwrap_or(content), "auto", today),
        "extracted_at": timestamp(),
    }))
}

pub fn announcement_page_url(campus_base: &str, page: u64) -> String {
    let mut url = format!(
        "{}/portal/mahasiswa/?mod=student&act=pengumuman",
        campus_base.trim_end_matches('/')
    );
    if page > 1 {
        let _ = write!(url, "&page={page}");
    }
    url
}

pub fn stable_id(title: &str, date: Option<&str>, unit: Option<&str>) -> String {
    let key = |text: &str| collapse_spaces(text).trim().to_lowercase();
    hash(&[
        &key(title),
        date.unwrap_or_default(),
        &key(unit.unwrap_or_default()),
    ])
}

pub fn legacy_id(title: &str, date: Option<&str>, unit: Option<&str>, body: &str) -> String {
    hash(&[
        title,
        date.unwrap_or_default(),
        unit.unwrap_or_default(),
        body,
    ])
}

fn hash(fields: &[&str]) -> String {
    format!("{:x}", Sha1::digest(fields.join("|").as_bytes()))
}

pub fn stable_id_of(item: &Value) -> Option<String> {
    let title = item["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())?;
    Some(stable_id(
        title,
        item["published_date"].as_str(),
        item["publisher_unit"].as_str(),
    ))
}

pub fn legacy_id_of(item: &Value) -> Option<String> {
    Some(legacy_id(
        item["title"].as_str()?,
        item["published_date"].as_str(),
        item["publisher_unit"].as_str(),
        item["body_text"].as_str()?,
    ))
}

pub fn with_stable_ids(items: &mut [Value]) {
    let mut wordings = HashMap::<String, HashSet<String>>::new();
    for item in items.iter() {
        if let (Some(id), Some(legacy)) = (stable_id_of(item), item["legacy_id"].as_str()) {
            wordings.entry(id).or_default().insert(legacy.to_owned());
        }
    }
    for item in items {
        if let Some(legacy) = item["legacy_id"].as_str() {
            item["id"] = json!(
                stable_id_of(item)
                    .filter(|id| wordings[id].len() == 1)
                    .unwrap_or_else(|| legacy.to_owned())
            );
        }
    }
}

#[derive(Clone, Copy)]
enum Piece<'a> {
    Text(&'a str),
    Element(ElementRef<'a>),
}

impl<'a> Piece<'a> {
    fn element(self) -> Option<ElementRef<'a>> {
        match self {
            Self::Element(element) => Some(element),
            Self::Text(_) => None,
        }
    }

    fn text(self) -> String {
        match self {
            Self::Element(element) => element.text().collect(),
            Self::Text(text) => text.to_owned(),
        }
    }

    fn tag(self) -> Option<&'a str> {
        self.element().map(|element| element.value().name())
    }
}

fn children(element: ElementRef<'_>) -> impl Iterator<Item = Piece<'_>> {
    element.children().filter_map(|child| {
        if let Some(element) = ElementRef::wrap(child) {
            Some(Piece::Element(element))
        } else {
            child
                .value()
                .as_text()
                .map(|text| Piece::Text(text.as_ref()))
        }
    })
}

fn is_list(node: ElementRef<'_>) -> bool {
    node.value().name() == "div"
        && node
            .value()
            .has_class("table-full-width", CaseSensitivity::CaseSensitive)
}

fn collect_cells<'a>(parent: ElementRef<'a>, inside_list: bool, found: &mut Vec<Vec<Piece<'a>>>) {
    let nodes: Vec<_> = children(parent).collect();
    let mut loose = None;
    for (index, node) in nodes.iter().copied().enumerate() {
        let starts = inside_list && loose_start(node, &nodes[index + 1..]);
        if let Some(start) = loose {
            if !starts {
                continue;
            }
            found.push(nodes[start..index].to_vec());
            loose = None;
        }
        let Some(element) = node.element() else {
            continue;
        };
        if element.value().name() == "table" {
            if inside_list {
                found.extend(
                    table_rows(element)
                        .into_iter()
                        .flat_map(row_cells)
                        .filter(|cell| cell.value().name() == "td")
                        .map(|cell| children(cell).collect()),
                );
            }
        } else if starts {
            loose = Some(index);
        } else {
            collect_cells(element, inside_list || is_list(element), found);
        }
    }
    if let Some(start) = loose {
        found.push(nodes[start..].to_vec());
    }
}

fn loose_start(node: Piece<'_>, following: &[Piece<'_>]) -> bool {
    let Some(element) = node.element() else {
        return false;
    };
    if element.value().name() != "h5" && first(element, "h5").is_none() {
        return false;
    }
    let meta: String = following
        .iter()
        .copied()
        .take_while(|node| !matches!(node.tag(), Some("br" | "hr")))
        .map(Piece::text)
        .collect();
    re!(r"(?i)Dipublish\s+oleh").is_match(&meta)
}

fn parse_cell(cell: &[Piece<'_>], campus_base: &str, today: NaiveDate) -> Option<Value> {
    let separator = ["hr", "br"]
        .into_iter()
        .find_map(|tag| cell.iter().position(|node| node.tag() == Some(tag)));
    let (header, body) = separator.map_or((&cell[..0], cell), |index| {
        (&cell[..index], &cell[index + 1..])
    });
    let title = title(if header.is_empty() { cell } else { header });
    let meta = normalize(
        &header
            .iter()
            .copied()
            .map(Piece::text)
            .collect::<Vec<_>>()
            .join(" "),
    );
    let meta = if title.is_empty() {
        meta
    } else {
        meta.replacen(&title, "", 1)
    };
    let meta = meta.trim_matches([' ', ',', ':', '-', '\t', '\n']);
    let publication = re!(r"(?i)^(.*?)[\s,]*Dipublish\b")
        .captures(meta)
        .and_then(|parts| parts.get(1))
        .map_or(meta, |part| part.as_str())
        .trim_matches([' ', ',']);
    let published_label = (!publication.is_empty()).then_some(publication);
    let published_date = published_label.and_then(iso_date);
    let (publisher, unit) = publisher(meta);
    let body_text = plain_text(body);
    if title.is_empty() && body_text.is_empty() {
        return None;
    }
    let mut sanitizer = Sanitizer::new(campus_base);
    let mut body_html = String::new();
    sanitizer.render(body.iter().copied(), false, &mut body_html);
    let (category, category_label) = category(&title, &body_text);
    Some(json!({
        "id": stable_id(&title, published_date.as_deref(), unit),
        "legacy_id": legacy_id(&title, published_date.as_deref(), unit, &body_text),
        "title": title, "published_at": published_date.as_deref().map(|date| format!("{date}T00:00:00+07:00")),
        "published_date": published_date, "published_label": published_label, "publisher": publisher,
        "publisher_unit": unit, "publisher_unit_short": unit.map(unit_abbreviation),
        "category": category, "category_label": category_label,
        "excerpt": limit(&body_text.replace('\n', " "), 180),
        "body_text": body_text, "body_html": clean_html(&body_html), "links": sanitizer.links, "emails": sanitizer.emails,
        "deadlines": deadlines(&title, &body_text, today), "steps": steps(&body_text),
    }))
}

fn title(nodes: &[Piece<'_>]) -> String {
    for tag in ["h5", "h4", "h3", "h6", "h2", "h1", "b", "strong"] {
        for element in nodes.iter().filter_map(|node| node.element()) {
            let heading = if element.value().name() == tag {
                Some(element)
            } else {
                first(element, tag)
            };
            if let Some(text) = heading.map(cell_text).filter(|text| !text.is_empty()) {
                return text;
            }
        }
    }
    String::new()
}

fn publisher(meta: &str) -> (Option<&str>, Option<&str>) {
    let Some(parts) = re!(r"(?i)Dipublish\s+oleh\s*:?\s*(.+)$").captures(meta) else {
        return (None, None);
    };
    let who = parts.get(1).expect("publisher capture").as_str().trim();
    if let Some(parts) = re!(r"^(.*?)\s*\(([^()]*)\)\s*$").captures(who) {
        let part = |index| {
            parts
                .get(index)
                .map(|part| part.as_str().trim())
                .filter(|part| !part.is_empty())
        };
        (part(1), part(2))
    } else {
        ((!who.is_empty()).then_some(who), None)
    }
}

fn unit_abbreviation(unit: &str) -> String {
    let words: Vec<_> = re!(r"[\s/&,.\-]+")
        .split(unit)
        .filter(|word| {
            !word.is_empty()
                && !["dan", "serta", "and", "of", "the", "untuk", "di"]
                    .contains(&word.to_lowercase().as_str())
        })
        .collect();
    if words.len() < 2 {
        return unit.to_owned();
    }
    words
        .into_iter()
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

fn category(title: &str, body: &str) -> (&'static str, &'static str) {
    for text in [title, body] {
        for (category, label, pattern) in [
            (
                "semester_pendek",
                "Semester Pendek",
                re!(r"(?i:semester\s+(?:pendek|antara))|\bSP\b"),
            ),
            (
                "krs",
                "KRS & Her-Registrasi",
                re!(r"(?i)\bkrs\b|her[\s-]?registrasi|perwalian|mata\s?kuliah\s+tawar"),
            ),
            (
                "pembayaran",
                "Keuangan",
                re!(
                    r"(?i)pembayaran|\bbayar\b|tagihan|\bukt\b|\bspp\b|keuangan|biaya|kwitansi|kuitansi|pelunasan|\blunas\b|beasiswa"
                ),
            ),
            ("surat", "Surat", re!(r"(?i)\bsurat\b|legalisir")),
            (
                "akademik",
                "Akademik",
                re!(
                    r"(?i)akademik|kuliah|ujian|\buts\b|\buas\b|jadwal|nilai|\bkhs\b|transkrip|pddikti|data\s+mahasiswa|wisuda|yudisium|skripsi|kolokium|sidang|\bedom\b|\bcuti\b|kelulusan|kalender"
                ),
            ),
        ] {
            if pattern.is_match(text) {
                return (category, label);
            }
        }
    }
    ("umum", "Umum")
}

fn deadlines(title: &str, body: &str, today: NaiveDate) -> Vec<Value> {
    let mut found = BTreeMap::new();
    for line in std::iter::once(title).chain(body.lines()) {
        let dates = date_matches(line);
        let range_days: HashSet<_> = dates
            .iter()
            .filter_map(|(start, end)| Some([*start, (*end)?]))
            .flatten()
            .collect();
        for (start, end) in dates {
            if end.is_none() && range_days.contains(&start) {
                continue;
            }
            let (date, start) = end.map_or((start, None), |end| (end, Some(start)));
            found.entry((date, start)).or_insert_with(|| {
                let kind = if re!(r"(?i)paling\s+lambat|selambat|batas\s+(?:akhir|waktu|pengisian|pembayaran)|terakhir|deadline|tenggat|ditutup").is_match(line) {
                    "deadline"
                } else if start.is_some() { "period" } else { "date" };
                json!({"date": date.to_string(), "start": start.map(|date| date.to_string()),
                    "type": kind, "context": limit(line, 200), "is_future": date >= today})
            });
        }
    }
    found.into_values().collect()
}

fn steps(body: &str) -> Vec<Value> {
    let steps: Vec<_> = body
        .lines()
        .filter_map(|line| {
            let parts = re!(r"^([0-9]{1,2})[.)]\s+(\S.*)$").captures(line)?;
            Some(json!({"number": parts[1].parse::<u8>().ok()?, "text": parts[2].trim()}))
        })
        .collect();
    if steps.len() < 2 { vec![] } else { steps }
}

fn limit(text: &str, length: usize) -> String {
    let Some((offset, next)) = text.char_indices().nth(length) else {
        return text.to_owned();
    };
    let cut = &text[..offset];
    let cut = if next.is_whitespace() || cut.ends_with(char::is_whitespace) {
        cut.trim_end()
    } else {
        cut.rsplit_once(char::is_whitespace)
            .map_or("", |(prefix, _)| prefix.trim_end())
    };
    format!("{cut}...")
}

fn paging(node: Option<ElementRef<'_>>, page: u64, item_count: u64, campus_base: &str) -> Value {
    let total = node.and_then(|node| {
        let label = cell_text(node);
        re!(r"(?i)\[\s*\d+\s*-\s*\d+\s*(?:of|dari)\s*(\d+)\s*\]").captures(&label)?[1]
            .parse::<u64>()
            .ok()
    });
    let last = total.map(|total| total.div_ceil(PER_PAGE).max(1));
    let out_of_range = last.is_some_and(|last| page > last);
    let from = (item_count > 0 && !out_of_range)
        .then(|| (page - 1).saturating_mul(PER_PAGE).saturating_add(1));
    let to = from.map(|from| {
        from.saturating_add(item_count - 1)
            .min(total.unwrap_or(i64::MAX as u64))
    });
    let previous = (page > 1).then_some(page - 1);
    let next = last.filter(|last| page < *last).map(|_| page + 1);
    json!({
        "page": page, "per_page": PER_PAGE, "from": from, "to": to, "total": total, "last_page": last,
        "has_previous": previous.is_some(), "has_next": next.is_some(), "out_of_range": out_of_range,
        "previous_page": previous, "next_page": next,
        "previous_url": previous.map(|page| announcement_page_url(campus_base, page)),
        "next_url": next.map(|page| announcement_page_url(campus_base, page)),
    })
}

fn plain_text(nodes: &[Piece<'_>]) -> String {
    let mut buffer = String::new();
    for node in nodes {
        append_plain(*node, &mut buffer);
    }
    buffer
        .lines()
        .map(normalize)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn append_plain(node: Piece<'_>, buffer: &mut String) {
    let element = match node {
        Piece::Text(text) => {
            buffer.push_str(text);
            return;
        }
        Piece::Element(element) => element,
    };
    let tag = element.value().name();
    if matches!(tag, "br" | "hr") {
        buffer.push('\n');
        return;
    }
    if DROPPED.contains(&tag) {
        return;
    }
    if let Some(email) = cloudflare(element) {
        buffer.push_str(&email);
        return;
    }
    let block = BLOCKS.contains(&tag);
    match tag {
        "li" => buffer.push_str("\n• "),
        "td" | "th" => buffer.push(' '),
        _ if block => buffer.push('\n'),
        _ => {}
    }
    for child in children(element) {
        append_plain(child, buffer);
    }
    if block {
        buffer.push('\n');
    }
}

fn cloudflare(element: ElementRef<'_>) -> Option<String> {
    if let Some(encoded) = element.attr("data-cfemail") {
        return decode_cloudflare_email(encoded);
    }
    let href = element.attr("href").filter(|href| {
        element.value().name() == "a" && href.contains("/cdn-cgi/l/email-protection")
    })?;
    href.split_once('#')
        .and_then(|(_, fragment)| decode_cloudflare_email(fragment))
        .or_else(|| {
            decode_cloudflare_email(first(element, "[data-cfemail]")?.attr("data-cfemail")?)
        })
}

struct Sanitizer<'a> {
    campus_base: &'a str,
    campus_host: Option<String>,
    page_url: String,
    links: Vec<Value>,
    link_positions: HashMap<String, usize>,
    emails: Vec<String>,
    seen_emails: HashSet<String>,
}

impl<'a> Sanitizer<'a> {
    fn new(campus_base: &'a str) -> Self {
        Self {
            campus_base,
            campus_host: Url::parse(campus_base)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned)),
            page_url: announcement_page_url(campus_base, 1),
            links: vec![],
            link_positions: HashMap::new(),
            emails: vec![],
            seen_emails: HashSet::new(),
        }
    }

    fn render<'b>(
        &mut self,
        nodes: impl IntoIterator<Item = Piece<'b>>,
        inside_link: bool,
        html: &mut String,
    ) {
        for node in nodes {
            let element = match node {
                Piece::Text(text) => {
                    let text = collapse_spaces(text);
                    if inside_link {
                        escape(&text, html);
                    } else {
                        self.linkify(&text, html);
                    }
                    continue;
                }
                Piece::Element(element) => element,
            };
            let tag = element.value().name();
            if DROPPED.contains(&tag) {
                continue;
            }
            if let Some(email) = cloudflare(element) {
                self.email(&email);
                if inside_link {
                    escape(&email, html);
                } else {
                    link(&format!("mailto:{email}"), &escaped(&email), html);
                }
            } else if tag == "br" {
                html.push_str("<br>");
            } else if tag == "a" {
                self.anchor(element, inside_link, html);
            } else if tag == "img" {
                if let Some(url) = element
                    .attr("src")
                    .and_then(|src| self.resolve(src))
                    .filter(|url| web_url(url))
                {
                    let alt = element
                        .attr("alt")
                        .map(normalize)
                        .filter(|text| !text.is_empty());
                    self.remember_link(&url, Some(alt.as_deref().unwrap_or("Gambar")));
                }
            } else if ALLOWED.contains(&tag) {
                let _ = write!(html, "<{tag}");
                if matches!(tag, "td" | "th") {
                    for name in ["colspan", "rowspan"] {
                        if let Some(span) = element
                            .attr(name)
                            .map(str::trim)
                            .filter(|span| *span != "1" && re!(r"^[1-9][0-9]?$").is_match(span))
                        {
                            let _ = write!(html, " {name}=\"{span}\"");
                        }
                    }
                }
                html.push('>');
                self.render(children(element), inside_link, html);
                let _ = write!(html, "</{tag}>");
            } else if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                let mut inner = String::new();
                self.render(children(element), inside_link, &mut inner);
                html.push_str("<p>");
                if ["strong", "b"].into_iter().any(|tag| {
                    inner.trim().starts_with(&format!("<{tag}>"))
                        && inner.trim().ends_with(&format!("</{tag}>"))
                }) {
                    html.push_str(&inner);
                } else {
                    let _ = write!(html, "<strong>{inner}</strong>");
                }
                html.push_str("</p>");
            } else {
                let paragraph = BLOCKS.contains(&tag)
                    && !matches!(tag, "tbody" | "thead" | "tfoot" | "dl")
                    && !element
                        .child_elements()
                        .any(|child| BLOCKS.contains(&child.value().name()));
                if paragraph {
                    html.push_str("<p>");
                }
                self.render(children(element), inside_link, html);
                if paragraph {
                    html.push_str("</p>");
                }
            }
        }
    }

    fn anchor(&mut self, anchor: ElementRef<'_>, inside_link: bool, html: &mut String) {
        let url = (!inside_link)
            .then(|| anchor.attr("href").and_then(|href| self.resolve(href)))
            .flatten();
        let mut inner = String::new();
        self.render(children(anchor), inside_link || url.is_some(), &mut inner);
        let Some(url) = url else {
            html.push_str(&inner);
            return;
        };
        if re!(r"<[^>]*>").replace_all(&inner, "").trim().is_empty() {
            inner = escaped(url.strip_prefix("mailto:").unwrap_or(&url));
        }
        if let Some(email) = url.strip_prefix("mailto:") {
            self.email(email);
        } else if web_url(&url) {
            self.remember_link(&url, Some(&cell_text(anchor)));
        }
        link(&url, &inner, html);
    }

    fn email(&mut self, email: &str) {
        if self.seen_emails.insert(email.to_ascii_lowercase()) {
            self.emails.push(email.to_owned());
        }
    }

    fn linkify(&mut self, text: &str, html: &mut String) {
        let mut offset = 0;
        for parts in re!(r#"(?i)(?<url>\b(?:https?://|www\.)[^\s<>"']+)|(?<email>\b[a-z0-9._%+\-]+@[a-z0-9.\-]+\.[a-z]{2,}\b)"#).captures_iter(text) {
            let matched = parts.get(0).expect("link match");
            escape(&text[offset..matched.start()], html);
            offset = matched.end();
            let matched = matched.as_str();
            if parts.name("email").is_some() && valid_email(matched) {
                self.email(matched);
                link(&format!("mailto:{matched}"), &escaped(matched), html);
                continue;
            }
            let trimmed = trim_url_punctuation(matched);
            let candidate = if trimmed.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("www.")) { format!("https://{trimmed}") } else { trimmed.to_owned() };
            if parts.name("url").is_some() && let Some(url) = self.resolve(&candidate).filter(|url| web_url(url)) {
                self.remember_link(&url, None);
                link(&url, &escaped(trimmed), html);
                escape(&matched[trimmed.len()..], html);
            } else { escape(matched, html); }
        }
        escape(&text[offset..], html);
    }

    fn resolve(&self, href: &str) -> Option<String> {
        let href = re!(r"[\x00-\x1F\x7F]").replace_all(href, "");
        let href = href.trim();
        if href.is_empty() || href.starts_with('#') {
            return None;
        }
        if let Some(parts) = re!(r"(?i)^mailto:([^?]+)").captures(href) {
            let email = percent_decode_str(parts[1].trim()).decode_utf8().ok()?;
            return valid_email(&email).then(|| format!("mailto:{email}"));
        }
        if let Some(parts) = re!(r"(?i)^tel:(.+)$").captures(href) {
            let number = re!(r"[^0-9+]").replace_all(&parts[1], "");
            return (!number.is_empty()).then(|| format!("tel:{number}"));
        }
        let target = if href.starts_with("//") {
            format!("https:{}", href.replace(' ', "%20"))
        } else if re!(r"(?i)^[a-z][a-z0-9+.\-]*:").is_match(href) {
            if !re!(r"(?i)^https?://[^/\\]").is_match(href) {
                return None;
            }
            href.replace(' ', "%20")
        } else {
            Url::parse(&self.page_url)
                .ok()?
                .join(href)
                .ok()?
                .to_string()
        };
        let url = Url::parse(&target).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return None;
        }
        if url.host_str() == self.campus_host.as_deref()
            && url.query_pairs().any(|(key, value)| {
                (key.eq_ignore_ascii_case("mod") && value.eq_ignore_ascii_case("logout"))
                    || (key.eq_ignore_ascii_case("act")
                        && re!(r"(?i)^(?:kesesuaian|jobdel\w*|\w*del\w*|\w*hapus\w*)$")
                            .is_match(&value))
            })
        {
            return None;
        }
        Some(target)
    }

    fn remember_link(&mut self, url: &str, label: Option<&str>) {
        let Ok(parsed) = Url::parse(url) else { return };
        let host = parsed.host_str().unwrap_or_default();
        let path = parsed.path();
        let is_form = matches!(
            host,
            "forms.gle" | "forms.office.com" | "forms.microsoft.com" | "form.jotform.com"
        ) || (host == "docs.google.com" && path.starts_with("/forms"))
            || host.ends_with(".typeform.com");
        let is_file =
            re!(r"(?i)\.(?:pdf|docx?|xlsx?|pptx?|odt|ods|zip|rar|7z|csv|txt|jpe?g|png|gif|webp)$")
                .is_match(path)
                || (host == "drive.google.com" && path.starts_with("/file/"));
        let (kind, default) = if is_form {
            (
                "form",
                if host.contains("google") || host == "forms.gle" {
                    "Formulir Google"
                } else {
                    "Formulir"
                }
                .into(),
            )
        } else if is_file {
            let basename = path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or("Berkas");
            ("file", percent_decode_str(basename).decode_utf8_lossy())
        } else {
            ("link", host.strip_prefix("www.").unwrap_or(host).into())
        };
        let label = label
            .filter(|label| !label.is_empty() && !re!(r"(?i)^(?:https?://|www\.)").is_match(label));
        if let Some(index) = self.link_positions.get(url).copied() {
            if let Some(label) = label
                && self.links[index]["label"] == default.as_ref()
            {
                self.links[index]["label"] = json!(label);
            }
        } else {
            self.link_positions.insert(url.to_owned(), self.links.len());
            self.links.push(json!({"label": label.unwrap_or(&default), "url": url,
                "is_file": is_file, "is_campus_file": campus_file_path(url, self.campus_base).is_some(), "kind": kind}));
        }
    }
}

fn web_url(url: &str) -> bool {
    re!(r"(?i)^https?://").is_match(url)
}

fn trim_url_punctuation(url: &str) -> &str {
    let punctuation = ['.', ',', ';', ':', '!', '?', '\'', '"'];
    let mut url = url.trim_end_matches(punctuation);
    while url.ends_with(')') && url.matches('(').count() < url.matches(')').count() {
        url = url[..url.len() - 1].trim_end_matches(punctuation);
    }
    url
}

fn link(url: &str, inner: &str, html: &mut String) {
    html.push_str("<a href=\"");
    escape(url, html);
    html.push('"');
    if web_url(url) {
        html.push_str(" target=\"_blank\" rel=\"noopener noreferrer\"");
    }
    let _ = write!(html, ">{inner}</a>");
}

fn escaped(text: &str) -> String {
    let mut output = String::new();
    escape(text, &mut output);
    output
}

fn escape(text: &str, output: &mut String) {
    for character in text.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#039;"),
            _ => output.push(character),
        }
    }
}

fn collapse_spaces(text: &str) -> String {
    re!(r"\s+")
        .replace_all(&text.replace('\u{200B}', ""), " ")
        .into_owned()
}

fn clean_html(html: &str) -> String {
    let html = re!(r" {2,}").replace_all(html, " ");
    let html = re!(r">\s+<(/?(?:p|table|tr|td|th|ul|ol|li|br)\b)").replace_all(&html, "><$1");
    let mut html = re!(r"<(/?(?:p|table|tr|ul|ol|li)|td|th)>\s+")
        .replace_all(&html, "<$1>")
        .into_owned();
    loop {
        let empty = re!(r"<(p|strong|b|em|i|li)>(?:\s|<br>)*</(p|strong|b|em|i|li)>").replace_all(
            &html,
            |parts: &regex::Captures<'_>| {
                if parts[1] == parts[2] {
                    String::new()
                } else {
                    parts[0].to_owned()
                }
            },
        );
        let leading = re!(r"<p>(?:\s|<br>)+").replace_all(&empty, "<p>");
        let trailing = re!(r"(?:\s|<br>)+</p>").replace_all(&leading, "</p>");
        if trailing == html {
            break;
        }
        html = trailing.into_owned();
    }
    re!(r"^(?:\s|<br>)+|(?:\s|<br>)+$")
        .replace_all(&html, "")
        .trim()
        .to_owned()
}
