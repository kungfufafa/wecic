use std::collections::HashMap;

use scraper::{ElementRef, Html};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;

use super::common::{
    cell_text, first, main_content, query_parameter, row_cells, select, table_rows, timestamp,
};
use super::dates::iso_date;
use super::krs_page::{
    academic_year, dpa_from_rows, label_key, labelled_rows, nullable_value, semester_value,
    student_photo_path,
};
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str, config: &PortalConfig) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html, config))
}

pub fn parse(html: &str, config: &PortalConfig) -> Value {
    parse_with_base(html, &config.base_url)
}

pub fn parse_with_base(html: &str, campus_base: &str) -> Value {
    let page = Html::parse_document(html);
    let content = main_content(&page);
    let rows = labelled_rows(content);
    let mut by_key = HashMap::new();
    for row in &rows {
        by_key.entry(row.key.as_str()).or_insert(row.cell);
    }
    let dpa = dpa_from_rows(&rows);
    let history = select(content, "table").into_iter().find_map(history_table);
    let latest = history
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            let semester = entry["semester"].as_i64()?;
            Some((semester, &entry["krs_id"]))
        })
        .fold(None, |latest, candidate| {
            Some(
                latest
                    .filter(|(semester, _)| *semester >= candidate.0)
                    .unwrap_or(candidate),
            )
        });
    json!({
        "found": dpa.is_some() || history.is_some(),
        "student": student_block(content, &by_key, campus_base),
        "dpa": dpa,
        "krs_history": history.as_deref().unwrap_or_default(),
        "latest_krs_id": latest.map(|(_, id)| id),
        "latest_semester_number": latest.map(|(semester, _)| semester),
        "krs_add_action_detected": first(content, ".linkadd a, .linkadd button, .linkadd form, .linkadd input").is_some(),
        "extracted_at": timestamp(),
    })
}

fn student_block(
    content: ElementRef<'_>,
    rows: &HashMap<&str, ElementRef<'_>>,
    campus_base: &str,
) -> Value {
    let value = |key| {
        rows.get(key)
            .and_then(|cell| nullable_value(&cell_text(*cell)))
    };
    let (nim, name) = rows
        .get("nimnama")
        .map_or((None, None), |cell| nim_and_name(*cell));
    let photo_path = first(content, "img[src*='fotostudent']")
        .and_then(|photo| student_photo_path(photo.attr("src")?, campus_base));
    json!({
        "photo_path": photo_path,
        "program": value("programstudi").or_else(|| value("prodi")),
        "cohort": value("angkatan"),
        "nim": nim.or_else(|| value("nim")),
        "name": name.or_else(|| value("nama")),
        "status": value("statusmahasiswa").or_else(|| value("status")),
    })
}

fn nim_and_name(cell: ElementRef<'_>) -> (Option<String>, Option<String>) {
    if let [nim, name, ..] = select(cell, "b").as_slice() {
        return (
            nullable_value(&cell_text(*nim)),
            nullable_value(&cell_text(*name)),
        );
    }
    let text = cell_text(cell);
    let (nim, name) = text.split_once('/').unwrap_or((&text, ""));
    (nullable_value(nim), nullable_value(name))
}

fn history_table(table: ElementRef<'_>) -> Option<Vec<Value>> {
    let mut rows = table_rows(table).into_iter();
    let columns = rows.find_map(|row| history_columns(&row_cells(row)))?;
    Some(rows.filter_map(|row| history_row(row, &columns)).collect())
}

fn history_columns(cells: &[ElementRef<'_>]) -> Option<HashMap<&'static str, usize>> {
    let mut columns = HashMap::new();
    for (index, cell) in cells.iter().enumerate() {
        let field = match label_key(&cell_text(*cell)).as_str() {
            "ta" | "tahunakademik" | "thakademik" => "academic_year",
            "tanggal" | "tanggalkrs" | "tgl" => "date",
            "semester" | "smt" => "semester",
            "aksi" => "action",
            _ => continue,
        };
        columns.entry(field).or_insert(index);
    }
    (columns.contains_key("academic_year") && columns.contains_key("semester")).then_some(columns)
}

fn history_row(row: ElementRef<'_>, columns: &HashMap<&str, usize>) -> Option<Value> {
    let krs_id = select(row, "a[href*='viewkrs']")
        .into_iter()
        .find_map(|link| {
            let href = link.attr("href")?;
            if query_parameter(href, "act").as_deref()? != "viewkrs" {
                return None;
            }
            let id = query_parameter(href, "id")?;
            if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let id = id.parse::<i64>().unwrap_or(i64::MAX);
            (id > 0).then_some(id)
        })?;
    let cells = row_cells(row);
    let value = |column| {
        columns
            .get(column)
            .and_then(|index| cells.get(*index))
            .map_or_else(String::new, |cell| cell_text(*cell))
    };
    let (semester, is_regular, label) = semester_value(&value("semester"));
    Some(json!({
        "krs_id": krs_id,
        "academic_year": academic_year(&value("academic_year")),
        "date": iso_date(&value("date")),
        "semester": semester,
        "semester_is_regular": is_regular,
        "semester_label": label,
    }))
}
