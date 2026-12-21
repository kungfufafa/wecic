use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};

use super::common::{cell_text, cloudflare_email, first, normalize, re, select, text, timestamp};
use super::student_course::{course_info, schedule_info};
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html))
}

pub fn parse(html: &str) -> Value {
    let page = Html::parse_document(html);
    let root = page.root_element();
    let mut student = Map::new();
    if let Some(card) = first(root, ".card") {
        for row in select(card, "table tr") {
            let cells = select(row, "td");
            let [label, _, value, ..] = cells.as_slice() else {
                continue;
            };
            let key = match text(*label).to_ascii_lowercase().as_str() {
                "program studi" => "program_studi",
                "n i m" | "nim" => "nim",
                "nama" => "nama",
                _ => continue,
            };
            student.insert(
                key.into(),
                json!(re!(r"<[^>]*>").replace_all(&text(*value), "").trim()),
            );
        }
    }
    let classes: Vec<_> = select(root, ".card").into_iter().filter_map(|card| {
        let title = first(card, ".header .title, .header h4")?;
        if !text(title).to_ascii_lowercase().contains("daftar kelas yang diikuti") { return None; }
        first(card, "table")
    }).flat_map(|table| select(table, "tr").into_iter().skip(1)).filter_map(|row| {
        let cells = select(row, "td");
        let [no, schedule, course, lecturer, join, ..] = cells.as_slice() else { return None };
        let course = course_info(*course, true);
        if course["name"].as_str().is_none_or(|name| name.is_empty() || name == "0") { return None; }
        Some(json!({"no": text(*no), "schedule": schedule_info(*schedule),
            "course_info": course, "lecturer_info": lecturer_info(*lecturer), "join_link": join_info(*join)}))
    }).take(20).collect();
    let semester = select(root, ".card .header .title, .card .header h4")
        .into_iter()
        .rev()
        .find_map(|node| {
            let heading = text(node);
            let captures = re!(r"(?i)Semester[ \t\n\r\x0B\x0C]*:[ \t\n\r\x0B\x0C]*([0-9]+)")
                .captures(&heading)?;
            Some(json!({"semester": &captures[1]}))
        });
    json!({
        "student_info": if student.is_empty() { json!([]) } else { Value::Object(student) },
        "classes": classes,
        "semester_info": semester.unwrap_or(json!([])),
        "extracted_at": timestamp(),
    })
}

fn lecturer_info(cell: ElementRef<'_>) -> Value {
    let html = first(cell, "b").unwrap_or(cell).inner_html();
    let name = re!(r"(?i)<br\s*/?>")
        .split(&html)
        .map(|line| normalize(&re!(r"<[^>]*>").replace_all(line, "")))
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let name = re!(r"(?i)\s*(?:Kontak|Email)\s+Dosen\s*:.*$").replace(&name, "");
    let body = cell_text(cell);
    let contact = re!(r"(?i)Kontak\s+Dosen\s*:\s*(\+?\d[\d\s-]*\d)").captures(&body);
    let email = cloudflare_email(cell).or_else(|| {
        let parts = re!(r"(?i)Email\s+Dosen\s*:\s*([^\s@]+@[^\s@]+\.[^\s@]+)").captures(&body)?;
        Some(parts[1].to_owned())
    });
    json!({"name": name.trim(), "contact": contact.as_ref().map(|parts| parts[1].trim()), "email": email})
}

fn join_info(cell: ElementRef<'_>) -> Value {
    let Some(link) = first(cell, "a") else {
        return json!([]);
    };
    let href = link.attr("href").unwrap_or_default();
    let mut params = Map::new();
    for (key, pattern) in [
        ("id", re!(r"id=([0-9]+)")),
        ("dosen_id", re!(r"dosen_id=([0-9]+)")),
        ("course_id", re!(r"course_id=([0-9]+)")),
    ] {
        if let Some(parts) = pattern.captures(href) {
            params.insert(key.into(), json!(&parts[1]));
        }
    }
    json!({"link": href, "params": if params.is_empty() { json!([]) } else { Value::Object(params) }, "text": text(link)})
}
