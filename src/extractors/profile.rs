use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};

use crate::config::portal::PortalConfig;

use super::common::{cloudflare_email, first, re, resolve_url, select, text, timestamp};
use super::{ExtractionError, ensure_not_login};

const PERSONAL: &[(&str, &str)] = &[
    ("program studi", "program_studi"),
    ("angkatan", "angkatan"),
    ("nim", "nim"),
    ("nama", "nama"),
    ("status", "status"),
    ("tempat lahir", "tempat_lahir"),
    ("tanggal lahir", "tanggal_lahir"),
    ("jenis kelamin", "jenis_kelamin"),
];
const CONTACT: &[(&str, &str)] = &[
    ("alamat rumah", "alamat_rumah"),
    ("kota", "kota"),
    ("propinsi", "propinsi"),
    ("kodepos", "kodepos"),
    ("telp", "telp"),
    ("hp", "hp"),
    ("alamat email", "email"),
];
const EDUCATION: &[(&str, &str)] = &[
    ("nisn", "nisn"),
    ("tingkat pendidikan", "tingkat_pendidikan"),
    ("asal sekolah", "asal_sekolah"),
    ("alamat", "alamat_sekolah"),
    ("kota", "kota_sekolah"),
    ("propinsi", "propinsi_sekolah"),
    ("negara", "negara_sekolah"),
    ("telp", "telp_sekolah"),
];

pub fn extract(html: &str, config: &PortalConfig) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html, config))
}

pub fn parse(html: &str, config: &PortalConfig) -> Value {
    let campus_base = config.base_url.trim_end_matches('/');
    parse_with_base(
        html,
        campus_base,
        &format!("{campus_base}/portal/mahasiswa/?mod=student&act=profile"),
    )
}

pub fn parse_with_base(html: &str, campus_base: &str, profile_url: &str) -> Value {
    let page = Html::parse_document(html);
    let root = page.root_element();
    let first_card = first(root, ".card");
    let tables = select(root, ".card .table");
    json!({
        "personal_data": table_data(first_card.and_then(|card| first(card, ".table")), PERSONAL, false),
        "contact_data": table_data(tables.get(1).copied(), CONTACT, true),
        "education_data": table_data(tables.get(2).copied(), EDUCATION, false),
        "photo_url": first_card.and_then(|card| photo_url(card, campus_base, profile_url)),
        "extracted_at": timestamp(),
    })
}

fn table_data(table: Option<ElementRef<'_>>, labels: &[(&str, &str)], contact: bool) -> Value {
    let mut data = Map::new();
    if let Some(table) = table {
        for row in select(table, "tr") {
            let cells = select(row, "td");
            if let [label, _, value, ..] = cells.as_slice()
                && let Some((_, key)) = labels
                    .iter()
                    .find(|(label_text, _)| text(*label).eq_ignore_ascii_case(label_text))
            {
                let decoded = contact.then(|| cloudflare_email(*value)).flatten();
                let value = decoded.unwrap_or_else(|| text(*value));
                data.insert(
                    (*key).into(),
                    json!(re!(r"<[^>]*>").replace_all(&value, "").trim()),
                );
            }
        }
    }
    if data.is_empty() {
        json!([])
    } else {
        Value::Object(data)
    }
}

fn photo_url(card: ElementRef<'_>, campus_base: &str, profile_url: &str) -> Option<String> {
    let photo = first(card, "img")?;
    let source = photo.attr("src")?;
    let alt = photo.attr("alt").unwrap_or_default();
    if source.is_empty() || source == "0"
        || re!(r"(?i)no[-_ ]?photo|no[-_ ]?pic|no[-_ ]?foto|no[-_ ]?image|tanpa[-_ ]?foto|placeholder|default[-_]?(user|avatar|photo)|blank")
            .is_match(&format!("{source} {alt}"))
    {
        return None;
    }
    if source.starts_with("http") {
        return Some(source.into());
    }

    let decoded = html_escape::decode_html_entities(source);
    let source = decoded.trim();
    let fallback = || {
        format!(
            "{}/{}",
            campus_base.trim_end_matches('/'),
            source.trim_start_matches('/')
        )
    };
    let resolved = match source {
        "" | "#" => profile_url.into(),
        _ if source.starts_with('?') => format!("{}{source}", profile_url.split('?').next()?),
        _ if source.starts_with('/') => fallback(),
        _ => format!(
            "{}/{source}",
            profile_url.rsplit_once('/')?.0.trim_end_matches('/')
        ),
    };
    let valid = resolve_url(&resolved, campus_base)
        .zip(resolve_url(campus_base, campus_base))
        .is_some_and(|(url, base)| url.scheme() == "https" && url.host_str() == base.host_str());
    Some(if valid { resolved } else { fallback() })
}
