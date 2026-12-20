use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use scraper::{ElementRef, Html};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;

use super::common::{
    campus_file_path, cell_text, first, main_content, normalize, re, row_cells, select, table_rows,
    timestamp,
};
use super::dates::today_wib;
use super::portal_context::notice;
use super::{ExtractionError, ensure_not_login};

const STATUSES: [&str; 4] = ["valid", "invalid", "pending", "unknown"];

pub fn extract(html: &str, config: &PortalConfig) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse_at(html, config, today_wib()))
}

pub fn parse_at(html: &str, config: &PortalConfig, today: NaiveDate) -> Value {
    let page = Html::parse_document(html);
    let content = main_content(&page);
    let base = &config.base_url;
    let paragraphs: Vec<_> = select(content, "p")
        .into_iter()
        .filter(|node| outside_tables(*node))
        .map(cell_text)
        .filter(|text| !text.is_empty())
        .collect();
    let entries = entries(content, base);
    let counts = stat_counts(content);
    let totals = total_points(&paragraphs);
    let (required, source) = required_points(&paragraphs, config.skkm.required_points);
    let guide = guide(content, base);
    let year = guide.as_deref().and_then(|path| {
        re!(r"(?:^|[^0-9])(20[0-9]{2})(?:[^0-9]|$)").captures(path.rsplit('/').next()?)?[1]
            .parse::<u32>()
            .ok()
    });
    let found = entries.is_some()
        && select(content, "h1, h2, h3, h4")
            .into_iter()
            .any(|heading| {
                cell_text(heading)
                    .to_lowercase()
                    .contains("daftar data skkm")
            });
    let entries = entries.unwrap_or_default();
    json!({
        "found": found,
        "stats": {"stat_counts": status_values(counts), "total_points": status_values(totals.map(number)),
            "required_points": number(required), "required_points_source": source},
        "graduation_status": graduation_status(&paragraphs),
        "summary": summarize(&entries, counts, totals, required),
        "entries": entries,
        "notice": notice(content, "skkm", today),
        "message": first(content, "#message").map(cell_text).filter(|text| !text.is_empty()),
        "guide_path": guide, "guide_year": year,
        "add_available": select(content, "a[href*='act=addskkm']").into_iter().any(outside_tables),
        "extracted_at": timestamp(),
    })
}

fn outside_tables(node: ElementRef<'_>) -> bool {
    !node
        .ancestors()
        .filter_map(ElementRef::wrap)
        .any(|parent| parent.value().name() == "table")
}

fn status_index(text: &str) -> usize {
    let text = normalize(text).to_lowercase();
    if re!(r"\b(?:tidak|bukan)\s+(?:(?:sudah|telah|lolos)\s+)?(?:di|ter)?(?:valid(?:asi)?|setujui|terima|sah)\b|\btidak\s+lolos\b|tidak\s*valid|ditolak|invalid|gagal").is_match(&text) {
        1
    } else if re!(r"belum|menunggu|proses|pending|diajukan").is_match(&text) {
        2
    } else if re!(r"valid|diterima|disetujui|sah\b").is_match(&text) {
        0
    } else {
        3
    }
}

fn status_values<T: serde::Serialize>([valid, invalid, pending]: [T; 3]) -> Value {
    json!({"valid": valid, "invalid": invalid, "pending": pending})
}

fn stat_counts(content: ElementRef<'_>) -> [Option<usize>; 3] {
    let mut counts = [None; 3];
    for node in select(content, ".small-box .inner") {
        if let (Some(label), Some(value)) = (first(node, "p"), first(node, "h2, h3")) {
            let status = status_index(&cell_text(label));
            if let Some(target) = counts.get_mut(status)
                && target.is_none()
            {
                *target = re!(r"[0-9]+")
                    .find(&cell_text(value))
                    .and_then(|digits| digits.as_str().parse().ok());
            }
        }
    }
    counts
}

fn total_points(paragraphs: &[String]) -> [Option<f64>; 3] {
    let patterns = [
        re!(r"(?i)total\s+poin(?:t)?\s+(?:yang\s+)?(?:sudah\s+)?valid\s*:?\s*(-?\d+(?:[.,]\d+)?)"),
        re!(r"(?i)total\s+poin(?:t)?\s+(?:yang\s+)?tidak\s+valid\s*:?\s*(-?\d+(?:[.,]\d+)?)"),
        re!(
            r"(?i)total\s+poin(?:t)?\s+(?:yang\s+)?belum\s+(?:di)?validasi\s*:?\s*(-?\d+(?:[.,]\d+)?)"
        ),
    ];
    patterns.map(|pattern| {
        paragraphs
            .iter()
            .find_map(|text| points(&pattern.captures(text)?[1]))
    })
}

fn required_points(
    paragraphs: &[String],
    configured: Option<u32>,
) -> (Option<f64>, Option<&'static str>) {
    let patterns = [
        re!(
            r"(?i)(?:minimal|minimum|sekurang-kurangnya|paling\s+sedikit|target|syarat|wajib|dibutuhkan|diperlukan)\s+(?:poin(?:t)?|nilai)(?:\s+skkm)?\s*:?\s*(-?\d+(?:[.,]\d+)?)"
        ),
        re!(
            r"(?i)(?:minimal|minimum|sekurang-kurangnya|paling\s+sedikit|target|syarat|wajib|dibutuhkan|diperlukan)\D{0,60}?(-?\d+(?:[.,]\d+)?)\s*(?:poin(?:t)?|skkm)\b"
        ),
    ];
    for text in paragraphs {
        for pattern in patterns {
            if let Some(value) = pattern
                .captures(text)
                .and_then(|parts| points(&parts[1]))
                .filter(|value| *value > 0.0)
            {
                return (Some(value), Some("portal"));
            }
        }
    }
    configured
        .filter(|points| *points > 0)
        .map_or((None, None), |points| {
            (Some(f64::from(points)), Some("config"))
        })
}

fn graduation_status(paragraphs: &[String]) -> Value {
    let message = paragraphs
        .iter()
        .find_map(|text| {
            Some(
                re!(r"(?i)status\s+kelulusan(?:\s+skkm)?\s*:?\s*(.*)$")
                    .captures(text)?
                    .get(1)?
                    .as_str()
                    .trim(),
            )
        })
        .filter(|text| !text.is_empty());
    let met = message
        .filter(|text| re!(r"(?i)memenuhi").is_match(text))
        .map(|text| !re!(r"(?i)belum|tidak").is_match(text));
    json!({"text": message, "is_met": met})
}

fn column_key(label: &str) -> Option<&'static str> {
    let lower = label.to_lowercase();
    let key = re!(r"[^a-z0-9]+").replace_all(&lower, " ");
    let key = key.trim();
    if matches!(key, "no" | "nomor") {
        return Some("no");
    }
    for (field, labels) in [
        ("name", &["nama"][..]),
        ("level", &["tingkat"]),
        ("type", &["jenis"]),
        ("activity", &["kegiatan", "kategori"]),
        ("points", &["nilai", "poin", "point"]),
        ("status", &["status"]),
        ("attachment", &["lampiran", "bukti"]),
        ("actions", &["aksi", "action"]),
    ] {
        if labels.iter().any(|label| key.contains(label)) {
            return Some(field);
        }
    }
    None
}

fn entries(content: ElementRef<'_>, base: &str) -> Option<Vec<Value>> {
    for table in select(content, "table") {
        let mut rows = table_rows(table)
            .into_iter()
            .map(row_cells)
            .filter(|cells| !cells.is_empty());
        for _ in 0..3 {
            let Some(cells) = rows.next() else { break };
            let mut headers = HashMap::new();
            for (index, cell) in cells.into_iter().enumerate() {
                if let Some(key) = column_key(&cell_text(cell)) {
                    headers.entry(key).or_insert(index);
                }
            }
            if headers.contains_key("name")
                && (headers.contains_key("status") || headers.contains_key("points"))
            {
                return Some(
                    rows.filter_map(|cells| entry(&cells, &headers, base))
                        .collect(),
                );
            }
        }
    }
    None
}

fn entry(cells: &[ElementRef<'_>], headers: &HashMap<&str, usize>, base: &str) -> Option<Value> {
    if cells.len() < 2 || cells.iter().all(|cell| cell.value().name() == "th") {
        return None;
    }
    let get = |key| cells.get(*headers.get(key)?).copied();
    let text = |key| get(key).map(cell_text).filter(|text| !text.is_empty());
    let name = text("name")?;
    let points_label = text("points");
    let status_label = text("status");
    let attachment = get("attachment").and_then(|cell| first(cell, "a[href]"));
    let actions = get("actions").map_or_else(Vec::new, action_elements);
    let no = text("no").and_then(|text| re!(r"^[0-9]+").find(&text)?.as_str().parse::<u64>().ok());
    let path = attachment.and_then(|link| campus_file_path(link.attr("href")?, base));
    Some(json!({
        "no": no, "skkm_id": action_id(&actions), "name": name, "activity": text("activity"),
        "level": text("level"), "type": text("type"), "points": number(points_label.as_deref().and_then(points)),
        "points_label": points_label, "status": STATUSES[status_label.as_deref().map_or(3, status_index)],
        "status_label": status_label, "has_attachment": attachment.is_some(), "attachment_path": path,
        "has_actions": !actions.is_empty(), "action_types": action_types(&actions),
    }))
}

fn action_elements(cell: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    select(
        cell,
        "a, button, input[type='submit'], input[type='button'], form",
    )
    .into_iter()
    .filter(|node| {
        node.value().name() == "form"
            || !node
                .ancestors()
                .filter_map(ElementRef::wrap)
                .take_while(|parent| *parent != cell)
                .any(|parent| parent.value().name() == "form")
    })
    .collect()
}

fn action_types(actions: &[ElementRef<'_>]) -> Vec<&'static str> {
    let mut seen = HashSet::new();
    actions
        .iter()
        .map(|action| {
            let html = action.html();
            let signal = html_escape::decode_html_entities(&html).to_lowercase();
            if re!(r"hapus|delete|trash|remove|act=del").is_match(&signal) {
                "delete"
            } else if re!(r"ubah|edit|update|pencil|act=upd").is_match(&signal) {
                "edit"
            } else if re!(r"lihat|view|detail|preview|fa-eye").is_match(&signal) {
                "view"
            } else {
                "unknown"
            }
        })
        .filter(|kind| seen.insert(*kind))
        .collect()
}

fn action_id(actions: &[ElementRef<'_>]) -> Option<String> {
    actions.iter().find_map(|action| {
        let hidden = select(*action, "input[type='hidden']")
            .into_iter()
            .find(|input| {
                matches!(
                    input
                        .attr("name")
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .as_str(),
                    "id" | "skkm_id" | "id_skkm" | "idskkm"
                )
            });
        if let Some(value) = hidden
            .and_then(|input| input.attr("value"))
            .map(str::trim)
            .filter(|value| re!(r"^[A-Za-z0-9_-]+$").is_match(value))
        {
            return Some(value.to_owned());
        }
        let html = action.html();
        Some(
            re!(r"(?i)[?&](?:id|skkm_id|id_skkm|idskkm)=([A-Za-z0-9_-]+)")
                .captures(&html_escape::decode_html_entities(&html))?[1]
                .to_owned(),
        )
    })
}

fn guide(content: ElementRef<'_>, base: &str) -> Option<String> {
    let mut fallback = None;
    for link in select(content, "a[href*='files/skkm/']")
        .into_iter()
        .filter(|link| outside_tables(*link))
    {
        let Some(path) = link
            .attr("href")
            .and_then(|href| campus_file_path(href, base))
        else {
            continue;
        };
        if format!("{} {path}", cell_text(link))
            .to_lowercase()
            .contains("pedoman")
        {
            return Some(path);
        }
        fallback.get_or_insert(path);
    }
    fallback
}

#[derive(Default)]
struct Activity<'a> {
    name: &'a str,
    entries: usize,
    points: [f64; 3],
}

fn summarize(
    entries: &[Value],
    counts: [Option<usize>; 3],
    totals: [Option<f64>; 3],
    required: Option<f64>,
) -> Value {
    let mut activity_indices = HashMap::new();
    let mut activities = Vec::<Activity<'_>>::new();
    let mut entry_counts = [0; 4];
    let mut entry_totals = [0.0; 3];
    let mut has_points = false;
    for entry in entries {
        let status = STATUSES
            .iter()
            .position(|status| entry["status"] == *status)
            .expect("known entry status");
        entry_counts[status] += 1;
        let name = entry["activity"].as_str().unwrap_or("Tanpa kategori");
        let index = *activity_indices.entry(name).or_insert_with(|| {
            activities.push(Activity {
                name,
                ..Activity::default()
            });
            activities.len() - 1
        });
        let activity = &mut activities[index];
        activity.entries += 1;
        if let Some(points) = entry["points"].as_f64()
            && let Some(total) = entry_totals.get_mut(status)
        {
            *total += points;
            activity.points[status] += points;
            has_points = true;
        }
    }
    let ([valid, invalid, pending], source) = if totals.iter().any(Option::is_some) {
        (totals, Some("portal_totals"))
    } else if has_points {
        (entry_totals.map(Some), Some("entries"))
    } else {
        ([None; 3], None)
    };
    let target = required.zip(valid);
    let match_counts = (!entries.is_empty() && counts.iter().all(Option::is_some)).then(|| {
        counts
            == [
                Some(entry_counts[0]),
                Some(entry_counts[1]),
                Some(entry_counts[2]),
            ]
    });
    let by_activity: Vec<_> = activities.into_iter().map(|activity| json!({
        "activity": activity.name, "entries": activity.entries,
        "valid_points": number(Some(activity.points[0])), "invalid_points": number(Some(activity.points[1])),
        "pending_points": number(Some(activity.points[2])),
    })).collect();
    json!({
        "valid_points": number(valid), "invalid_points": number(invalid), "pending_points": number(pending),
        "potential_points": number(valid.map(|valid| valid + pending.unwrap_or_default())), "points_source": source,
        "remaining_points": number(target.map(|(required, valid)| (required - valid).max(0.0))),
        "progress_percent": target.map(|(required, valid)| ((valid / required * 100.0).clamp(0.0, 100.0) * 10.0).round() / 10.0),
        "entry_counts": {"total": entries.len(), "valid": entry_counts[0], "invalid": entry_counts[1], "pending": entry_counts[2], "unknown": entry_counts[3]},
        "stat_counts_match_entries": match_counts, "points_by_activity": by_activity,
    })
}

fn points(text: &str) -> Option<f64> {
    let text = normalize(text);
    let digits = re!(r"-?\d+(?:[.,]\d+)*").find(&text)?.as_str();
    let digits = if re!(r"^-?\d{1,3}(?:\.\d{3})+$").is_match(digits) {
        digits.replace('.', "")
    } else {
        digits.replace(',', ".")
    };
    digits.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn number(value: Option<f64>) -> Value {
    value.map_or(Value::Null, |value| {
        if value.fract() == 0.0 && value.abs() < i64::MAX as f64 {
            json!(value as i64)
        } else {
            json!(value)
        }
    })
}
