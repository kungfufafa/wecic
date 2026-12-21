use chrono::NaiveDate;
use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};
use url::form_urlencoded;

use super::ExtractionError;
use super::common::{
    cell_text, cloudflare_email, first, normalize, re, row_cells, select, table_rows, timestamp,
};
use super::dates::{iso_date, today_wib};
use super::sipandai_classes;

pub fn extract_class_list(html: &str) -> Result<Value, ExtractionError> {
    sipandai_classes::extract(html)
}

pub fn detect_content_type(body: &str) -> &'static str {
    let lower = body.to_ascii_lowercase();
    if body.starts_with("%PDF-")
        || re!(r#"(?i)\.(?:pdf|docx?|xlsx?|pptx?|zip|rar)(?:\?[^"'<\s]*)?["']?\s*$"#).is_match(body)
    {
        "file_download"
    } else if re!(r#"(?i)<input[^>]+type=['"]password['"]"#).is_match(body)
        && re!(r#"(?i)<input[^>]+name=['"](?:username|user|email|nim|login)['"]"#).is_match(body)
    {
        "login_page"
    } else if lower.contains("mata kuliah") || lower.contains("dosen") {
        "class_info"
    } else if re!(r"(?i)<title>[^<]*(?:error|not found|forbidden)[^<]*</title>").is_match(body)
        || lower.contains("halaman tidak ditemukan")
    {
        "error_page"
    } else if body.contains("<table") && lower.contains("mahasiswa") {
        "students_list"
    } else {
        "unknown"
    }
}

pub fn extract_class_detail(html: &str, request_url: &str) -> Value {
    parse_class_detail_at(html, request_url, today_wib())
}

pub fn parse_class_detail_at(html: &str, request_url: &str, today: NaiveDate) -> Value {
    let page = Html::parse_document(html);
    let root = page.root_element();
    let rows = detail_rows(root);
    let (course, lecturer) = class_info(&rows);
    let materials = course_materials(root);
    let attendance = class_attendance(root, &materials, today);
    let found = re!(r"(?i)[A-Z1-9]").is_match(course["code"].as_str().unwrap_or_default())
        || re!(r"\p{L}").is_match(
            &re!(r"(?i)\bSKS\b").replace_all(course["name"].as_str().unwrap_or_default(), ""),
        )
        || !materials.is_empty()
        || attendance["meetings"]
            .as_array()
            .is_some_and(|meetings| !meetings.is_empty());
    json!({
        "request_url": request_url,
        "content_type": detect_content_type(html),
        "course_info": course,
        "lecturer_info": lecturer,
        "attendance_info": attendance,
        "assignment_history": assignment_history(root),
        "course_materials": materials,
        "file_info": file_info(html),
        "students_list": students(root),
        "extracted_at": timestamp(),
        "found": found,
    })
}

fn data_cells(row: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    row_cells(row)
        .into_iter()
        .filter(|cell| cell.value().name() == "td")
        .collect()
}

fn detail_rows(root: ElementRef<'_>) -> Vec<Vec<ElementRef<'_>>> {
    select(root, ".card .content table tr")
        .into_iter()
        .map(data_cells)
        .filter(|cells| !cells.is_empty())
        .collect()
}

fn class_info(rows: &[Vec<ElementRef<'_>>]) -> (Value, Value) {
    let mut course =
        json!({"name": "", "code": "", "credits": "", "class_name": "", "rps_link": ""});
    let mut lecturer =
        json!({"name": "", "nidn": "", "contact": "", "email": "", "contact_info": ""});
    for cells in rows {
        let [label, _, value, ..] = cells.as_slice() else {
            continue;
        };
        let label = cell_text(*label).to_ascii_lowercase();
        let bold = first(*value, "b");
        let text = cell_text(bold.unwrap_or(*value));
        if label.contains("nama mata kuliah") {
            if let Some(parts) = bold.and_then(|_| {
                re!(r"(?i)^([A-Z0-9]+)\s*-\s*(.+)\s*-\s*(\d+)\s*SKS$").captures(&text)
            }) {
                course["code"] = json!(&parts[1]);
                course["name"] = json!(parts[2].trim());
                course["credits"] = json!(&parts[3]);
            } else {
                course["name"] = json!(text);
            }
        }
        if label.contains("nama kelas") {
            course["class_name"] = json!(text);
        }
        if label.contains("rps")
            && let Some(link) = first(*value, "a")
        {
            course["rps_link"] = json!(link.attr("href"));
        }
        if label.contains("nama dosen") {
            lecturer["name"] = json!(text);
        }
        if label.contains("nomor kontak dosen") {
            let text = cloudflare_email(*value).map_or_else(
                || text.clone(),
                |email| {
                    re!(r"(?i)\[\s*email\s+protected\s*\]")
                        .replace_all(&text, regex::NoExpand(&email))
                        .into_owned()
                },
            );
            if let Some(parts) = re!(r"(\d[\d\s-]+)\s*/\s*([^@\s]+@[^@\s]+)").captures(&text) {
                lecturer["contact"] = json!(parts[1].trim());
                lecturer["email"] = json!(parts[2].trim());
            }
            lecturer["contact_info"] = json!(text);
        }
    }
    (course, lecturer)
}

fn file_info(body: &str) -> Value {
    let mut info = Map::new();
    if let Some(parts) = re!(r#"(?i)filename="?([^"]+)"?"#).captures(body) {
        info.insert("filename".into(), json!(&parts[1]));
    }
    if let Some(parts) = re!(r"(?i)(\d+(?:\.\d+)?)\s*(KB|MB|GB)").captures(body) {
        info.insert("size".into(), json!(format!("{} {}", &parts[1], &parts[2])));
    }
    if let Some(parts) = re!(r"(?i)\.(pdf|docx?|xlsx?|pptx?|zip|rar)$").captures(body) {
        info.insert("type".into(), json!(parts[1].to_ascii_uppercase()));
    }
    if info.is_empty() {
        json!([])
    } else {
        json!(info)
    }
}

fn students(root: ElementRef<'_>) -> Vec<Value> {
    select(root, "table")
        .into_iter()
        .filter(|table| {
            select(*table, "th").into_iter().any(|header| {
                matches!(
                    cell_text(header).to_ascii_lowercase().as_str(),
                    "nim" | "nama" | "no" | "mahasiswa"
                )
            })
        })
        .flat_map(table_rows)
        .filter_map(|row| {
            let cells = row_cells(row);
            let [nim, name, ..] = cells.as_slice() else {
                return None;
            };
            let (nim, name) = (cell_text(*nim), cell_text(*name));
            (!matches!(nim.as_str(), "" | "0") && !matches!(name.as_str(), "" | "0"))
                .then(|| json!({"nim": nim, "name": name}))
        })
        .take(100)
        .collect()
}

fn headed_cards<'a>(
    root: ElementRef<'a>,
    selector: &str,
    heading: &str,
) -> Vec<(String, Option<ElementRef<'a>>)> {
    select(root, ".card")
        .into_iter()
        .filter_map(|card| {
            let title = cell_text(first(card, selector)?);
            title
                .contains(heading)
                .then(|| (title, first(card, "table")))
        })
        .collect()
}

fn link_info(anchor: ElementRef<'_>) -> Value {
    json!({"href": anchor.attr("href"), "text": cell_text(anchor)})
}

fn assignment_history(root: ElementRef<'_>) -> Value {
    let mut assignments = Vec::new();
    let mut average = None;
    for (_, table) in headed_cards(root, ".header .title, .header h6", "Histori Upload Tugas") {
        let Some(table) = table else { continue };
        for (index, row) in table_rows(table).into_iter().enumerate() {
            let cells = data_cells(row);
            if index > 0
                && let [no, date, meeting, file, score, ..] = cells.as_slice()
            {
                let mut assignment = json!({"no": cell_text(*no), "date": cell_text(*date), "meeting": cell_text(*meeting),
                    "file_info": first(*file, "a").map(link_info), "score": cell_text(*score)});
                if let Some(anchor) = first(row, r#"a[href*="jobdel"]"#) {
                    assignment["delete_info"] = link_info(anchor);
                }
                assignments.push(assignment);
            }
            if cells.len() >= 2
                && cell_text(row)
                    .to_ascii_lowercase()
                    .contains("rata-rata nilai tugas")
            {
                average = cells
                    .last()
                    .copied()
                    .map(cell_text)
                    .filter(|text| !text.is_empty());
            }
        }
    }
    json!({"assignments": assignments, "average_score": average})
}

fn course_materials(root: ElementRef<'_>) -> Vec<Value> {
    headed_cards(root, ".header .title, .header h5", "Materi Perkuliahan").into_iter()
        .filter_map(|(_, table)| table).flat_map(table_rows).filter_map(|row| {
            let cell = *data_cells(row).first()?;
            let content = cell.inner_html();
            let title = rich_text_to_plain(&re!(r"<h6>(.+?)</h6>").captures(&content)?[1]);
            let number = |text: &str| re!(r"(?i)Pertemuan\s+(\d+)").captures(text)?[1].parse::<u64>().ok();
            let join = select(cell, r#"a[href*="act=discuss"]"#).last().copied().or_else(|| {
                select(cell, "a").into_iter().rev().find(|anchor| re!(r"(?i)Join\s+Pertemuan").is_match(&cell_text(*anchor)))
            });
            let mut material = json!({"title": title, "meeting_number": number(&title).or_else(|| number(&cell_text(join?)))});
            if let Some(parts) = re!(r"(?i)([\p{L}'’]+),\s*(\d{1,2})\s+(\p{L}+)\s+(\d{4})").captures(&rich_text_to_plain(&content)) {
                material["date"] = json!(format!("{}, {} {} {}", &parts[1], &parts[2], &parts[3], &parts[4]));
            }
            if let Some(parts) = re!(r"Jam : (\d+:\d+)").captures(&content) {
                material["time"] = json!(&parts[1]);
            }
            let end = join.and_then(|anchor| content.rfind(&anchor.html())).unwrap_or(content.len());
            if let Some(parts) = re!(r"(?is)<h6>\s*Uraian Pokok Pembahasan\s*:\s*</h6>(.+?)(?:<hr\b|$)").captures(&content[..end]) {
                material["description"] = json!(rich_text_to_plain(&parts[1]));
            }
            if let Some(join) = join { material["join_link"] = link_info(join); }
            Some(material)
        }).collect()
}

fn rich_text_to_plain(html: &str) -> String {
    let with_breaks = re!(r"(?i)<\s*(?:br|/p|/div|/li|/h[1-6]|/tr)\s*/?>").replace_all(html, "\n");
    let without_tags = re!(r"(?s)<!--.*?-->|<[^>]*(?:>|$)").replace_all(&with_breaks, "");
    let text = html_escape::decode_html_entities(&without_tags).replace('\u{a0}', " ");
    text.lines()
        .map(|line| re!(r"[ \t]+").replace_all(line.trim(), " ").into_owned())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn class_attendance(root: ElementRef<'_>, materials: &[Value], today: NaiveDate) -> Value {
    let mut student = String::new();
    let mut meetings = Vec::new();
    for (title, table) in headed_cards(root, ".header .title, .header h6", "Presensi Kehadiran") {
        student = title.replace("Presensi Kehadiran", "").trim().to_owned();
        let Some(table) = table else { continue };
        let rows = table_rows(table);
        let header = rows
            .iter()
            .copied()
            .find(|row| cell_text(*row).contains("P."));
        let numbers: Vec<u64> = if let Some(header) = header {
            row_cells(header)
                .into_iter()
                .filter(|cell| cell.value().name() == "th")
                .filter_map(|cell| {
                    let text = cell_text(cell);
                    re!(r"P\.(\d+)").captures(&text)?[1].parse().ok()
                })
                .collect()
        } else {
            (1..=rows.first().map_or(0, |row| data_cells(*row).len()) as u64).collect()
        };
        meetings = rows
            .into_iter()
            .skip(usize::from(header.is_some()))
            .flat_map(|row| {
                data_cells(row)
                    .into_iter()
                    .zip(numbers.iter().copied())
                    .map(|(cell, number)| attendance_cell(cell, number))
            })
            .collect();
    }
    let summary = attendance_summary(&mut meetings, materials, today);
    json!({"student_name": student, "meetings": meetings, "summary": summary})
}

fn attendance_cell(cell: ElementRef<'_>, number: u64) -> Value {
    let mut status = "unknown";
    let mut details = Map::new();
    if let Some(image) = first(cell, "img") {
        let source = image.attr("src");
        let path = source.unwrap_or_default();
        details.insert("image_src".into(), json!(source));
        status = if path.contains("bolos.jpg") {
            "absent"
        } else if path.contains("hadir.jpg") || path.contains("present.jpg") {
            "present"
        } else if path.contains("izin.jpg") || path.contains("permit.jpg") {
            "permit"
        } else if path.contains("sakit.jpg") {
            "sick"
        } else {
            status
        };
    }
    if let Some(button) = first(cell, "button") {
        let text = cell_text(button);
        let title = button.attr("title");
        if let Some(parts) = title.and_then(|title| {
            re!(r"\w+,\s+(\d+)\s+(\w+)\s+(\d+),\s+Jam\s+(\d+:\d+)").captures(title)
        }) {
            details.insert(
                "attendance_date".into(),
                json!(format!("{} {} {}", &parts[1], &parts[2], &parts[3])),
            );
            details.insert("attendance_time".into(), json!(&parts[4]));
        }
        status = match text.as_str() {
            "H" if title.is_some_and(|title| re!(r"(?i)terlambat|telat|late").is_match(title)) => {
                "late"
            }
            "H" => "present",
            "A" | "α" => "absent",
            "I" => "permit",
            "S" => "sick",
            _ => status,
        };
        details.insert("button_text".into(), json!(text));
        details.insert("button_title".into(), json!(title));
        details.insert("button_bgcolor".into(), json!(button.attr("bgcolor")));
    }
    json!({"meeting_number": number, "status": status, "details": if details.is_empty() { json!([]) } else { json!(details) }})
}

fn attendance_summary(meetings: &mut [Value], materials: &[Value], today: NaiveDate) -> Value {
    if meetings.is_empty() {
        return json!([]);
    }
    let mut last_held = materials
        .iter()
        .enumerate()
        .filter_map(|(index, material)| {
            let future = material["date"]
                .as_str()
                .and_then(iso_date)
                .and_then(|date| date.parse::<NaiveDate>().ok())
                .is_some_and(|date| date > today);
            (!future).then(|| {
                material["meeting_number"]
                    .as_u64()
                    .unwrap_or(index as u64 + 1)
            })
        })
        .max()
        .unwrap_or_default();
    for meeting in meetings.iter() {
        if matches!(
            meeting["status"].as_str(),
            Some("present" | "late" | "permit" | "sick")
        ) || !meeting["details"]["attendance_date"].is_null()
        {
            last_held = last_held.max(meeting["meeting_number"].as_u64().unwrap_or_default());
        }
    }
    for meeting in meetings.iter_mut() {
        if meeting["meeting_number"].as_u64().unwrap_or_default() > last_held
            && matches!(meeting["status"].as_str(), Some("absent" | "unknown"))
            && meeting["details"]["attendance_date"].is_null()
        {
            meeting["status"] = json!("upcoming");
        }
    }
    let count = |status| {
        meetings
            .iter()
            .filter(|meeting| meeting["status"] == status)
            .count()
    };
    let late = count("late");
    let present = count("present") + late;
    let upcoming = count("upcoming");
    let held = meetings.len() - upcoming;
    let rate = if held == 0 {
        0.0
    } else {
        (present as f64 / held as f64 * 1000.0).round() / 10.0
    };
    json!({"total_meetings": meetings.len(), "present": present, "late": late, "absent": count("absent"),
        "permit": count("permit"), "sick": count("sick"), "attendance_rate": rate, "last_updated": timestamp(),
        "upcoming": upcoming, "held_meetings": held})
}

pub fn extract_meeting_detail(html: &str, request_url: &str) -> Value {
    let page = Html::parse_document(html);
    let root = page.root_element();
    let breadcrumb = first(root, ".header .title");
    let meeting_info = json!({
        "title": first(root, ".app-page-title").map(cell_text).unwrap_or_default(),
        "breadcrumb": breadcrumb.map(cell_text).unwrap_or_default(),
        "class_ref": breadcrumb.and_then(breadcrumb_class_ref),
    });
    let rows = detail_rows(root);
    let (lecturer, schedule, rps, attendance) = meeting_metadata(&rows);
    let (assignment, conformity, instructions) = meeting_actions(&rows);
    let materials = meeting_materials(&rows);
    let found = [
        &meeting_info["breadcrumb"],
        &lecturer["name"],
        &schedule["date"],
        &materials["main_topic"],
        &materials["assignment_topic"],
        &attendance["status"],
    ]
    .into_iter()
    .any(|value| value.as_str().is_some_and(|text| !text.trim().is_empty()));
    json!({
        "request_url": request_url, "content_type": "meeting_detail", "found": found, "meeting_info": meeting_info,
        "lecturer_info": lecturer, "schedule_info": schedule, "rps_info": rps, "attendance_info": attendance,
        "assignment_info": assignment, "conformity_info": conformity, "materials": materials,
        "instructions": instructions, "extracted_at": timestamp(),
    })
}

fn breadcrumb_class_ref(breadcrumb: ElementRef<'_>) -> Option<Value> {
    for anchor in select(breadcrumb, "a[href]") {
        let href = html_escape::decode_html_entities(anchor.attr("href")?);
        let Some((_, query)) = href.split('#').next().and_then(|href| href.split_once('?')) else {
            continue;
        };
        let params: std::collections::HashMap<_, _> =
            form_urlencoded::parse(query.as_bytes()).collect();
        if params.get("act").is_none_or(|act| act != "download") {
            continue;
        }
        let mut reference = Map::new();
        for key in ["id", "dosen_id", "course_id"] {
            let value = params.get(key).filter(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
            })?;
            reference.insert(key.into(), json!(value));
        }
        return Some(json!(reference));
    }
    None
}

fn meeting_metadata(rows: &[Vec<ElementRef<'_>>]) -> (Value, Value, Value, Value) {
    let mut lecturer = json!({"name": ""});
    let mut schedule = json!({"date": "", "start_time": "", "attendance_time": ""});
    let mut rps = json!({"file_link": "", "file_text": ""});
    let (mut status, mut time) = (String::new(), String::new());
    for cells in rows {
        let [label, _, cell, ..] = cells.as_slice() else {
            continue;
        };
        let label = cell_text(*label).to_ascii_lowercase();
        let value = cell_text(*cell);
        if label.contains("nama dosen") {
            lecturer["name"] = json!(value);
        }
        if label.contains("tanggal pertemuan") {
            schedule["date"] = json!(value);
        } else if label.contains("mulai kelas jam") {
            schedule["start_time"] = json!(value);
        } else if label.contains("absensi kehadiran")
            && let Some(parts) = re!(r"Absen Jam : (\d{2}:\d{2}:\d{2})").captures(&value)
        {
            schedule["attendance_time"] = json!(&parts[1]);
        }
        if label.contains("absensi kehadiran") {
            if let Some(parts) =
                re!(r"(?i)^(.*?)\s*Absen Jam\s*:\s*(\d{2}:\d{2}(?::\d{2})?)").captures(&value)
            {
                let text = parts[1].trim();
                status = if text.is_empty() {
                    "Hadir".to_owned()
                } else {
                    text.to_owned()
                };
                time = parts[2].to_owned();
            } else {
                status = value;
            }
        }
        if label.contains("rps")
            && let Some(anchor) = first(*cell, "a")
        {
            rps = json!({"file_link": anchor.attr("href"), "file_text": cell_text(anchor)});
        }
    }
    let state = meeting_attendance_state(&status, &time);
    (
        lecturer,
        schedule,
        rps,
        json!({"status": status, "time": time, "state": state}),
    )
}

fn meeting_attendance_state(status: &str, time: &str) -> &'static str {
    let text = normalize(status).to_lowercase();
    if re!(r"\btidak\s+hadir\b|\balpa\b|\balpha\b|\bbolos\b|\bmangkir\b|^a$").is_match(&text) {
        return "absent";
    }
    let recorded = if text.contains("terlambat") {
        Some("late")
    } else if re!(r"\bizin\b").is_match(&text) {
        Some("permit")
    } else if re!(r"\bsakit\b").is_match(&text) {
        Some("sick")
    } else if re!(r"\bhadir\b").is_match(&text) {
        Some("present")
    } else {
        None
    };
    if !time.trim().is_empty() {
        return recorded.unwrap_or("present");
    }
    if re!(r"tidak\s+tersedia|belum\s+(?:dibuka|tersedia|dimulai)|ditutup|\btutup\b|berakhir|\bselesai\b|kadaluarsa|kedaluwarsa|expired").is_match(&text) {
        "unavailable"
    } else if re!(r"\bbelum\b|silakan|silahkan|\bscan\b|\bqr\b").is_match(&text) {
        "open"
    } else { recorded.unwrap_or("unknown") }
}

fn labelled_value<'a>(cells: &[ElementRef<'a>]) -> Option<ElementRef<'a>> {
    let separator = *cells.get(1)?;
    if matches!(cell_text(separator).as_str(), "" | ":") {
        Some(cells.get(2).copied().unwrap_or(separator))
    } else {
        Some(separator)
    }
}

fn meeting_actions(rows: &[Vec<ElementRef<'_>>]) -> (Value, Value, Value) {
    let mut assignment =
        json!({"deadline": "", "upload_link": "", "upload_text": "", "status_text": ""});
    let mut conformity = json!({"description": "", "yes_button": "", "no_button": ""});
    let mut instructions = json!({"deadline_text": "", "conformity_note": ""});
    for cells in rows {
        let Some(first_cell) = cells.first().copied() else {
            continue;
        };
        let text = cell_text(first_cell);
        let label = text.to_ascii_lowercase();
        if text.contains("Kesesuaian Materi") {
            conformity["description"] = json!(text);
        }
        if text.contains("Jika anda sudah melakukan absensi") {
            instructions["conformity_note"] = json!(text);
        }
        if label.contains("batas waktu upload")
            && let Some(cell) = labelled_value(cells)
        {
            instructions["deadline_text"] = json!(cell_text(cell));
        }
        if let [left, _, right, ..] = cells.as_slice() {
            for (key, cell) in [("yes_button", *left), ("no_button", *right)] {
                if let Some(anchor) = first(cell, r#"a[href*="act=kesesuaian"]"#) {
                    conformity[key] = link_info(anchor);
                }
            }
            if label.contains("upload tugas")
                && let Some(cell) = labelled_value(cells)
            {
                let value = cell_text(cell);
                let anchor = first(cell, "a");
                let link_text = anchor.map(cell_text).unwrap_or_default();
                let deadline = if link_text.is_empty() {
                    value.clone()
                } else {
                    normalize(&value.replace(&link_text, ""))
                };
                assignment["deadline"] = json!(if iso_date(&deadline).is_some() {
                    &deadline
                } else {
                    ""
                });
                assignment["status_text"] = json!(value);
                if let Some(anchor) = anchor {
                    assignment["upload_link"] = json!(anchor.attr("href"));
                    assignment["upload_text"] = json!(link_text);
                }
            }
        }
    }
    (assignment, conformity, instructions)
}

fn meeting_materials(rows: &[Vec<ElementRef<'_>>]) -> Value {
    let mut materials = json!({"main_topic": "", "main_description": "", "main_material_iframe": "",
        "assignment_topic": "", "assignment_instructions": "", "assignment_material_iframe": ""});
    for cell in rows.iter().filter_map(|cells| cells.first()) {
        let content = cell.inner_html();
        if let Some(parts) = re!(r"<h5>(.+?)</h5>").captures(&content) {
            materials["main_topic"] = json!(rich_text_to_plain(&parts[1]));
        }
        if let Some(parts) =
            re!(r"(?is)<h5>\s*Uraian Pokok Pembahasan\s*:\s*</h5>(.+?)<h4\b").captures(&content)
        {
            materials["main_description"] = json!(rich_text_to_plain(&parts[1]));
        }
        for (key, marker) in [
            ("main_material_iframe", "modul"),
            ("assignment_material_iframe", "latihan"),
        ] {
            if let Some(source) = select(*cell, "iframe[src]")
                .into_iter()
                .filter_map(|frame| frame.attr("src"))
                .find(|source| source.to_ascii_lowercase().contains(marker))
            {
                materials[key] = json!(source);
            }
        }
        if let Some(parts) = re!(r"(?i)<h4>\s*Instruksi Tugas Perkuliahan\s+([^:<]+?)\s*:\s*</h4>")
            .captures(&content)
        {
            let topic = rich_text_to_plain(&parts[1]);
            materials["assignment_topic"] = if topic.to_ascii_lowercase().starts_with("pertemuan") {
                json!(topic)
            } else {
                json!(format!("Pertemuan {topic}"))
            };
        }
        if let Some(parts) = re!(r"(?i)<h4>\s*Due Date Tugas\s+([^<]+?)\s*</h4>").captures(&content)
        {
            materials["assignment_instructions"] = json!(normalize(&parts[1]));
        }
    }
    materials
}
