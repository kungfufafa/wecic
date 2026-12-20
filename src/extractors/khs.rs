use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};

use crate::config::portal::PortalConfig;

use super::common::{
    cell_text, first, main_content, normalize, re, row_cells, select, table_rows, timestamp,
};
use super::{ExtractionError, ensure_not_login};

pub const SOURCE_SCORE: &str = "sipandai_score";
pub const SOURCE_KRS_DETAIL: &str = "student_krs_detail";

pub fn extract(html: &str, config: &PortalConfig) -> Result<Value, ExtractionError> {
    extract_source(html, SOURCE_SCORE, None, config)
}

pub fn extract_krs_grades(
    html: &str,
    krs_id: &str,
    config: &PortalConfig,
) -> Result<Value, ExtractionError> {
    if !re!(r"^[0-9]+$").is_match(krs_id) {
        return Err(ExtractionError::InvalidKrsId);
    }
    extract_source(html, SOURCE_KRS_DETAIL, Some(krs_id), config)
}

fn extract_source(
    html: &str,
    source: &str,
    krs_id: Option<&str>,
    config: &PortalConfig,
) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    let mut data = parse(html, config);
    data["source"] = json!(source);
    data["extracted_at"] = json!(timestamp());
    if let Some(id) = krs_id {
        data["krs_id"] = json!(id);
    }
    Ok(data)
}

pub fn parse(html: &str, config: &PortalConfig) -> Value {
    parse_with_transcript_url(
        html,
        &format!(
            "{}/portal/sipandai/views/transcripts/print.php",
            config.base_url.trim_end_matches('/')
        ),
    )
}

pub fn parse_with_transcript_url(html: &str, transcript_url: &str) -> Value {
    let page = Html::parse_document(html);
    let scope = main_content(&page);
    let semesters: Vec<_> = select(scope, "table")
        .into_iter()
        .filter_map(parse_table)
        .collect();
    json!({
        "found": !semesters.is_empty(),
        "semesters": semesters,
        "cumulative": cumulative_summary(scope),
        "transcript_print_url": first(scope, "a[href*='transcripts/print.php']").map(|_| transcript_url),
    })
}

fn parse_table(table: ElementRef<'_>) -> Option<Value> {
    let mut checked = 0;
    let mut rows = table_rows(table).into_iter().map(row_cells);
    let keys = loop {
        let cells = rows.next()?;
        if cells.is_empty() {
            continue;
        }
        let keys: Vec<_> = cells
            .into_iter()
            .map(|cell| column_key(&cell_text(cell)))
            .collect();
        if keys.iter().any(|key| key == "weight") && keys.iter().any(|key| key == "code") {
            break keys;
        }
        checked += 1;
        if checked == 3 {
            return None;
        }
    };
    let label = preceding_heading(table).map_or_else(String::new, cell_text);
    let semester = re!(r"(?i)Semester\s*:\s*([0-9]+|[A-Z])\b")
        .captures(&label)
        .map(|parts| {
            let value = &parts[1];
            if value.as_bytes()[0].is_ascii_digit() {
                json!(value.parse::<i64>().unwrap_or(i64::MAX))
            } else {
                json!(value.to_ascii_uppercase())
            }
        });
    let mut courses = Vec::new();
    let mut totals = Footer::default();
    for cells in rows.filter(|cells| !cells.is_empty()) {
        let texts: Vec<_> = cells.iter().copied().map(cell_text).collect();
        if cells.iter().any(|cell| {
            cell.attr("colspan")
                .and_then(|span| span.trim().parse::<i64>().ok())
                .is_some_and(|span| span > 1)
        }) || texts.iter().any(|text| {
            re!(r"(?i)^(?:total\s+sks|jumlah\s+mutu)$|indeks\s+prestasi\s+semester\s*:")
                .is_match(text)
        }) {
            let footer = parse_footer(&texts);
            totals.sks = footer.sks.or(totals.sks);
            totals.quality_points = footer.quality_points.or(totals.quality_points);
            totals.ips = footer.ips.or(totals.ips);
        } else if texts.len() == keys.len()
            && let Some(course) = course_row(&texts, &keys)
        {
            courses.push(course);
        }
    }
    let graded = courses
        .iter()
        .filter(|course| course["is_graded"] == true)
        .count();
    let ips = totals
        .ips
        .flatten()
        .filter(|ips| *ips != 0.0 || graded != 0);
    let status = match (courses.len(), graded) {
        (0, _) => "empty",
        (_, 0) => "pending",
        (count, graded) if graded < count => "partial",
        _ => "graded",
    };
    let columns: Vec<_> = keys
        .iter()
        .filter_map(|key| key.strip_prefix("component:"))
        .collect();
    Some(json!({
        "label": label, "semester": semester, "is_regular": semester.as_ref().is_some_and(Value::is_i64),
        "status": status, "columns": columns, "courses": courses,
        "course_count": courses.len(), "graded_count": graded,
        "total_sks": totals.sks, "total_quality_points": totals.quality_points, "ips": ips,
    }))
}

fn preceding_heading(table: ElementRef<'_>) -> Option<ElementRef<'_>> {
    let mut current = Some(table);
    while let Some(node) = current {
        if let Some(heading) =
            node.prev_siblings()
                .filter_map(ElementRef::wrap)
                .find_map(|sibling| {
                    sibling
                        .descendent_elements()
                        .filter(|element| element.value().name() == "h4")
                        .last()
                })
        {
            return Some(heading);
        }
        current = node.parent().and_then(ElementRef::wrap);
    }
    None
}

fn column_key(header: &str) -> String {
    let lower = normalize(header).to_ascii_lowercase();
    let label = re!(r"[^a-z0-9]+").replace_all(&lower, " ");
    match label.trim() {
        "no" | "nomor" => "number",
        "kode" | "kode mk" | "kode mata kuliah" | "kd mk" => "code",
        "nama mk" | "matakuliah" => "name",
        field if field.contains("mata kuliah") => "name",
        "sks" => "sks",
        "absen" | "absensi" | "kehadiran" | "presensi" => "component:absen",
        "tugas" | "tgs" => "component:tugas",
        "uts" => "component:uts",
        "uas" => "component:uas",
        "huruf" | "nilai huruf" => "letter",
        "nilai akhir" | "nilai angka" | "angka" | "na" => "score",
        "nilai" => "grade",
        "bobot" => "weight",
        "mutu" | "nilai mutu" => "quality_points",
        "" => "ignored",
        component => return format!("component:{}", component.replace(' ', "_")),
    }
    .into()
}

fn course_row(texts: &[String], keys: &[String]) -> Option<Value> {
    let (mut code, mut name, mut sks) = (String::new(), "", 0);
    let (mut score, mut letter, mut weight, mut quality_points) = (None, None, None, None);
    let mut components = Map::new();
    for (text, key) in texts.iter().zip(keys) {
        match key.as_str() {
            "code" => code = text.to_ascii_uppercase(),
            "name" => name = text,
            "sks" => sks = decimal(text).unwrap_or_default().round() as i64,
            "grade" => {
                if let Some(number) = decimal(text) {
                    score = Some(number);
                } else {
                    letter = parse_letter(text);
                }
            }
            "letter" => letter = parse_letter(text),
            "score" => score = decimal(text),
            "weight" => weight = decimal(text),
            "quality_points" => quality_points = decimal(text),
            key if key.starts_with("component:") => {
                components.insert(key[10..].into(), json!(decimal(text)));
            }
            _ => {}
        }
    }
    if code.is_empty() && name.is_empty() {
        return None;
    }
    if weight.is_none() {
        weight = match letter.as_deref() {
            Some("A") => Some(4.0),
            Some("B") => Some(3.0),
            Some("C") => Some(2.0),
            Some("D") => Some(1.0),
            Some("E") => Some(0.0),
            _ => None,
        };
    }
    let graded_weight = weight.filter(|_| {
        letter.as_deref().is_some_and(|letter| {
            re!(r"^(?:A|A-|AB|B\+|B|B-|BC|C\+|C|C-|CD|D\+|D|DE|E)$").is_match(letter)
        })
    });
    if quality_points.is_none() {
        quality_points = graded_weight.map(|weight| (sks as f64 * weight * 100.0).round() / 100.0);
    }
    Some(json!({
        "code": code, "name": name, "sks": sks,
        "components": if components.is_empty() { json!([]) } else { Value::Object(components) },
        "score": score, "letter": letter, "weight": weight, "quality_points": quality_points,
        "is_graded": graded_weight.is_some(),
    }))
}

fn parse_letter(text: &str) -> Option<String> {
    let letter = normalize(text).replace(' ', "").to_ascii_uppercase();
    (!letter.is_empty() && letter != "-").then_some(letter)
}

fn decimal(text: &str) -> Option<f64> {
    let mut text = normalize(text).replace(' ', "");
    if text.contains('.') && text.contains(',') {
        text = text.replace('.', "");
    }
    text.replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

#[derive(Default)]
struct Footer {
    sks: Option<i64>,
    quality_points: Option<f64>,
    ips: Option<Option<f64>>,
}

fn parse_footer(texts: &[String]) -> Footer {
    let mut footer = Footer::default();
    for (index, text) in texts.iter().enumerate() {
        let next = || texts.get(index + 1).and_then(|text| decimal(text));
        if re!(r"(?i)^total\s+sks$").is_match(text) {
            footer.sks = next().map(|sks| sks.round() as i64);
        } else if re!(r"(?i)^jumlah\s+mutu$").is_match(text) {
            footer.quality_points = next();
        } else if let Some(parts) =
            re!(r"(?i)indeks\s+prestasi\s+semester\s*:\s*([0-9]+(?:[.,][0-9]+)?)?").captures(text)
        {
            footer.ips = Some(
                parts
                    .get(1)
                    .map_or_else(next, |number| decimal(number.as_str())),
            );
        }
    }
    footer
}

fn cumulative_summary(scope: ElementRef<'_>) -> Option<Value> {
    let cell = select(scope, "td, th")
        .into_iter()
        .fold(None, |current, cell| {
            if re!(r"(?i)I\.?\s*P\.?\s*Kumulatif|Indeks\s+Prestasi\s+Kumulatif")
                .is_match(&cell_text(cell))
                && current.is_none_or(|ancestor| {
                    cell.ancestors()
                        .filter_map(ElementRef::wrap)
                        .any(|parent| parent == ancestor)
                })
            {
                Some(cell)
            } else {
                current
            }
        })?;
    let (mut ipk, mut total_sks, mut quality_points, mut remaining) = (None, None, None, None);
    let mut fields = Map::new();
    let mut letter_counts = Map::new();
    for (label, value) in cumulative_fields(cell) {
        let lower = label.to_ascii_lowercase();
        let snake = re!(r"[^a-z0-9]+").replace_all(&lower, "_");
        fields.insert(snake.trim_matches('_').into(), json!(value));
        if let Some(parts) = re!(r"(?i)^nilai\s+([a-e][+-]?)$").captures(&label) {
            letter_counts.insert(parts[1].to_ascii_uppercase(), json!(value as i64));
        } else if lower.contains("kumulatif") || lower == "ipk" {
            ipk = Some(value);
        } else if re!(r"(?i)sks\s+terkumpul").is_match(&label) {
            total_sks = Some(value as i64);
        } else if re!(r"(?i)sisa\s+sks").is_match(&label) {
            remaining = Some(value as i64);
        } else if re!(r"(?i)nilai\s+mutu|jumlah\s+mutu").is_match(&label) {
            quality_points = Some(value);
        }
    }
    let ipk = ipk?;
    Some(json!({
        "ipk": (!(ipk == 0.0 && total_sks.unwrap_or_default() == 0)).then_some(ipk),
        "sks_total": total_sks, "quality_points_total": quality_points, "sks_remaining": remaining,
        "target_sks": total_sks.zip(remaining).map(|(total, remaining)| total.saturating_add(remaining)),
        "letter_counts": if letter_counts.is_empty() { json!([]) } else { Value::Object(letter_counts) },
        "fields": fields,
    }))
}

fn cumulative_fields(cell: ElementRef<'_>) -> Vec<(String, f64)> {
    let mut fields = Vec::new();
    let insert = |fields: &mut Vec<(String, f64)>, label: &str, value: &str| {
        if let Some(value) = decimal(value) {
            let label = normalize(label);
            if let Some((_, previous)) = fields.iter_mut().find(|(key, _)| *key == label) {
                *previous = value;
            } else {
                fields.push((label, value));
            }
        }
    };
    for line in re!(r"(?i)<br\s*/?>").split(&cell.inner_html()) {
        let text = normalize(&re!(r"<[^>]*>").replace_all(line, ""));
        if let Some(parts) = re!(r"^(.+?)\s*:\s*([0-9.,]+)$").captures(&text) {
            insert(&mut fields, &parts[1], &parts[2]);
        }
    }
    if fields.is_empty() {
        for parts in re!(r"([^:\d]+?)\s*:\s*(\d+(?:[.,]\d+)?)").captures_iter(&cell_text(cell)) {
            insert(&mut fields, &parts[1], &parts[2]);
        }
    }
    fields
}
