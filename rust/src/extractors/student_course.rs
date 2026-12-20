use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};

use super::common::{
    cell_text, first, main_content, normalize, re, row_cells, select, table_rows, text, timestamp,
};
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html))
}

pub fn parse(html: &str) -> Value {
    let page = Html::parse_document(html);
    json!({
        "student_info": student_info(page.root_element()),
        "classes": classes(page.root_element()),
        "semester_info": semester_info(main_content(&page)),
        "extracted_at": timestamp(),
    })
}

fn student_info(scope: ElementRef<'_>) -> Value {
    let mut student = Map::new();
    for table in select(scope, ".card table, .info-section table") {
        for row in table_rows(table) {
            let cells = row_cells(row);
            let Some((label, values)) = cells.split_first() else {
                continue;
            };
            let key = match cell_text(*label).to_lowercase().as_str() {
                "program studi" => "program_studi",
                "n i m" | "nim" => "nim",
                "nama" | "nama mahasiswa" => "nama",
                _ => continue,
            };
            if !student.contains_key(key)
                && let Some(value) = values
                    .iter()
                    .copied()
                    .map(cell_text)
                    .find(|value| !value.is_empty() && value != ":")
            {
                student.insert(key.into(), json!(value));
            }
        }
    }
    if student.is_empty() {
        json!([])
    } else {
        Value::Object(student)
    }
}

fn classes(scope: ElementRef<'_>) -> Vec<Value> {
    select(scope, ".card")
        .into_iter()
        .filter_map(|card| {
            let title = first(card, ".header .title, .header h4")?;
            text(title)
                .to_ascii_lowercase()
                .contains("semester")
                .then(|| first(card, "table"))
                .flatten()
        })
        .flat_map(|table| select(table, "tr").into_iter().skip(1))
        .filter_map(|row| {
            let cells = select(row, "td");
            let [no, schedule, room, course, lecturer, ..] = cells.as_slice() else {
                return None;
            };
            let course = course_info(*course, false);
            if course["name"]
                .as_str()
                .is_none_or(|name| name.is_empty() || name == "0")
            {
                return None;
            }
            Some(json!({
                "no": text(*no),
                "schedule": schedule_info(*schedule),
                "class_room_info": room_info(*room),
                "course_info": course,
                "lecturer_info": lecturer_info(*lecturer),
            }))
        })
        .take(20)
        .collect()
}

fn clean_schedule_text(text: &str) -> String {
    let text = text.replace("&nbsp;", " ").replace('\u{a0}', " ");
    re!(r"[\t\n\x0B\x0C\r ]+")
        .replace_all(
            text.trim_matches([' ', '\t', '\n', '\r', '\x0B', '\0']),
            " ",
        )
        .into_owned()
}

fn display_day(day: &str) -> String {
    let mut lower = day.to_ascii_lowercase();
    lower[..1].make_ascii_uppercase();
    lower
}

pub(crate) fn schedule_info(cell: ElementRef<'_>) -> Value {
    let raw = clean_schedule_text(&text(cell));
    if let Some(parts) = re!(r"([A-Za-z0-9_]+)[ \t\n\r\x0B\x0C]+(([0-9]{2}:[0-9]{2}:[0-9]{2})-([0-9]{2}:[0-9]{2}:[0-9]{2}))").captures(&raw) {
        let (start, end) = (&parts[3], &parts[4]);
        json!({
            "day": display_day(&parts[1]), "start_time": start, "end_time": end,
            "time_range": &parts[2], "formatted_time": format!("{} - {}", &start[..5], &end[..5]), "raw": raw,
        })
    } else if let Some(day) = re!(r"[A-Za-z0-9_]+").find(&raw) {
        json!({"day": display_day(day.as_str()), "raw": raw})
    } else {
        json!({"raw": raw})
    }
}

fn room_info(cell: ElementRef<'_>) -> Value {
    let html = cell.inner_html();
    let mut lines = re!(r"(?i)<br\s*/?>").split(&html);
    if let (Some(first), Some(second)) = (lines.next(), lines.next()) {
        let strip = re!(r"<[^>]*>");
        let class = clean_schedule_text(&strip.replace_all(first, ""));
        let room = re!(r"(?i)<b>\s*([^<]+)\s*</b>")
            .captures(second)
            .map_or_else(
                || strip.replace_all(second, ""),
                |parts| parts.get(1).expect("room capture").as_str().into(),
            );
        return json!({"class_name": class, "room": clean_schedule_text(&room)});
    }
    let text = text(cell);
    if let Some(parts) = re!(r"^(.+?)\s+(Ruang\s+.+)$").captures(&text) {
        json!({"class_name": parts[1].trim(), "room": parts[2].trim()})
    } else {
        json!({"class_name": text})
    }
}

pub(crate) fn course_info(cell: ElementRef<'_>, normalize_plain_text: bool) -> Value {
    let html = cell.inner_html();
    let mut lines = re!(r"(?i)<br\s*/?>").split(&html);
    if let (Some(code), Some(name)) = (lines.next(), lines.next()) {
        let strip = re!(r"<[^>]*>");
        return json!({"code": normalize(&strip.replace_all(code, "")), "name": normalize(&strip.replace_all(name, ""))});
    }
    let text = if normalize_plain_text {
        cell_text(cell)
    } else {
        text(cell)
    };
    if let Some(parts) = re!(r"^([A-Z]{2,4}[0-9]{3,})\s+(.+)$").captures(&text) {
        json!({"code": &parts[1], "name": &parts[2]})
    } else {
        json!({"name": text})
    }
}

fn lecturer_info(cell: ElementRef<'_>) -> Value {
    let name = text(first(cell, "b").unwrap_or(cell));
    let name = re!(r"\s*Kontak Dosen\s*:.*$").replace(&name, "");
    let name = re!(r"\s*Email Dosen\s*:.*$").replace(&name, "");
    json!({"name": name.trim()})
}

fn semester_info(scope: ElementRef<'_>) -> Value {
    select(scope, ".card .header .title, .card .header h4")
        .into_iter()
        .find_map(|node| {
            let heading = cell_text(node);
            let parts = re!(r"(?i)\bsemester\s*:\s*([0-9]{1,2})\b").captures(&heading)?;
            Some(json!({"semester": &parts[1]}))
        })
        .unwrap_or(json!([]))
}
