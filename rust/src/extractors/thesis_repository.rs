use std::collections::HashSet;

use scraper::{ElementRef, Html};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use super::common::{
    campus_file_path, cell_text, first, main_content, normalize, re, row_cells, select, table_rows,
    timestamp,
};
use super::krs_page::{academic_year, label_key};
use super::{ExtractionError, ensure_not_login};

pub const PER_PAGE: u64 = 100;
pub const MAX_PAGES: u64 = 30;

pub fn extract(html: &str, page: u64, campus_base: &str) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html, page.max(1), campus_base))
}

pub fn parse(html: &str, page: u64, campus_base: &str) -> Value {
    let document = Html::parse_document(html);
    let content = main_content(&document);
    let table = select(content, "table").into_iter().find(|table| {
        table_rows(*table)
            .into_iter()
            .map(row_cells)
            .filter(|cells| !cells.is_empty())
            .take(3)
            .any(|cells| {
                let keys: Vec<_> = cells
                    .into_iter()
                    .map(|cell| label_key(&cell_text(cell)))
                    .collect();
                ["no", "ta", "programstudi"]
                    .into_iter()
                    .all(|required| keys.iter().any(|key| key == required))
            })
    });
    let records = table.map_or_else(Vec::new, |table| records(table, page, campus_base));
    json!({"found": table.is_some(), "records": records, "paging": paging(content, page), "extracted_at": timestamp()})
}

pub fn extract_index<'a>(
    first_html: &str,
    previous: Option<&Value>,
    campus_base: &str,
    mut next_html: impl FnMut(u64) -> Option<&'a str>,
) -> Result<Value, ExtractionError> {
    let first = extract(first_html, 1, campus_base)?;
    if first["found"] != true {
        return Err(ExtractionError::MissingRepositoryTable);
    }
    let paging = &first["paging"];
    if let Some(previous) = previous.filter(|previous| {
        previous["complete"] == true
            && !paging["total"].is_null()
            && previous["total"] == paging["total"]
            && !first["records"][0]["record_key"].is_null()
            && previous["first_record_key"] == first["records"][0]["record_key"]
            && previous["records"]
                .as_array()
                .is_some_and(|records| !records.is_empty())
    }) {
        return Ok(index_payload(
            previous["records"].as_array().expect("snapshot records"),
            paging,
            previous["pages_loaded"].as_u64().unwrap_or(1),
            true,
            true,
        ));
    }
    let mut seen = HashSet::new();
    let mut records = Vec::new();
    let mut current = first.clone();
    let last_page = paging["last_page"].as_u64();
    let limit = last_page.unwrap_or(MAX_PAGES).min(MAX_PAGES);
    loop {
        let page = current["paging"]["page"].as_u64().expect("page number");
        let current_records = current["records"].as_array().expect("page records");
        for record in current_records {
            if seen.insert(
                record["record_key"]
                    .as_str()
                    .expect("record key")
                    .to_owned(),
            ) {
                records.push(record.clone());
            }
        }
        let reached_end = current_records.is_empty()
            || current["paging"]["has_next"] == false
            || last_page.is_some_and(|last| page >= last);
        if reached_end || page >= limit {
            return Ok(index_payload(&records, paging, page, reached_end, false));
        }
        let Some(html) = next_html(page + 1) else {
            return Ok(index_payload(&records, paging, page, false, false));
        };
        current = extract(html, page + 1, campus_base)?;
        if current["found"] != true {
            return Ok(index_payload(&records, paging, page, false, false));
        }
    }
}

fn index_payload(
    records: &[Value],
    paging: &Value,
    loaded: u64,
    complete: bool,
    reused: bool,
) -> Value {
    json!({
        "found": !records.is_empty() || !paging["total"].is_null(), "records": records,
        "total": paging["total"], "record_count": records.len(), "pages_loaded": loaded,
        "last_page": paging["last_page"], "complete": complete, "reused_snapshot": reused,
        "first_record_key": records.first().map(|record| &record["record_key"]),
        "extracted_at": timestamp(), "_sync": {"data_origin": "upstream"},
    })
}

pub fn record_key(record: &Value) -> String {
    let fallback = || {
        format!(
            "{}|{}|{}",
            record["nim"].as_str().unwrap_or_default(),
            record["academic_year"].as_str().unwrap_or_default(),
            record["title"].as_str().unwrap_or_default().to_lowercase()
        )
    };
    let input = record["file_path"]
        .as_str()
        .map_or_else(fallback, str::to_owned);
    format!("{:x}", Sha1::digest(input.as_bytes()))
}

fn records(table: ElementRef<'_>, page: u64, campus_base: &str) -> Vec<Value> {
    let mut records = Vec::new();
    let mut current = None;
    for cells in table_rows(table)
        .into_iter()
        .map(row_cells)
        .filter(|cells| !cells.is_empty())
    {
        if let Some(parts) = re!(r"^([0-9]+)\.$").captures(&cell_text(cells[0])) {
            if let Some(record) = current.replace(main_row(
                &cells[1..],
                parts[1].parse().unwrap_or(u64::MAX),
                page,
                campus_base,
            )) {
                records.push(record);
            }
        } else if let Some(record) = &mut current {
            details(record, &cells);
        }
    }
    records.extend(current);
    records.retain(|record| record["title"] != "" || !record["file_path"].is_null());
    for record in &mut records {
        record["record_key"] = json!(record_key(record));
    }
    records
}

fn main_row(cells: &[ElementRef<'_>], no: u64, page: u64, campus_base: &str) -> Value {
    let (mut year, mut program, mut nim, mut author, mut path) = (None, None, None, None, None);
    for cell in cells.iter().copied() {
        if path.is_none()
            && let Some(link) = first(cell, "a[href*='.pdf'], a[href*='.PDF']")
        {
            path = link
                .attr("href")
                .and_then(|href| campus_file_path(href, campus_base));
            continue;
        }
        let text = cell_text(cell);
        if year.is_none()
            && let Some(value) = academic_year(&text)
        {
            year = Some(value);
            continue;
        }
        let html = re!(r"(?i)<br\s*/?>")
            .replace_all(&cell.inner_html(), "\n")
            .into_owned();
        let lines: Vec<_> = html
            .split('\n')
            .map(|line| normalize(&re!(r"<[^>]*>").replace_all(line, "")))
            .filter(|line| !line.is_empty())
            .collect();
        if nim.is_none()
            && let [id, rest @ ..] = lines.as_slice()
            && !rest.is_empty()
            && re!(r"^[0-9]{5,}$").is_match(id)
        {
            nim = Some(id.clone());
            author = Some(rest.join(" "));
            continue;
        }
        if program.is_none() && !text.is_empty() && !re!(r"^[0-9]+$").is_match(&text) {
            program = Some(text);
        }
    }
    json!({"no": no, "academic_year": year, "program": program, "nim": nim, "author": author,
        "title": "", "advisor_1": null, "advisor_2": null, "file_path": path, "page": page})
}

fn details(record: &mut Value, cells: &[ElementRef<'_>]) {
    let texts: Vec<_> = cells.iter().copied().map(cell_text).collect();
    for (index, text) in texts.iter().enumerate() {
        let field = match label_key(text).as_str() {
            "judulskripsi" | "judul" | "judultugasakhir" => "title",
            "pembimbing1" | "pembimbingi" => "advisor_1",
            "pembimbing2" | "pembimbingii" => "advisor_2",
            _ => continue,
        };
        let value = texts[index + 1..]
            .iter()
            .filter(|text| !text.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        let value = value.strip_prefix(':').unwrap_or(&value).trim();
        record[field] =
            json!((field == "title" || !["", "-", "--", ":"].contains(&value)).then_some(value));
        break;
    }
}

fn paging(content: ElementRef<'_>, page: u64) -> Value {
    let node = first(content, ".paging");
    let total = node.and_then(|node| {
        let label = cell_text(node);
        re!(r"(?i)\[\s*\d+\s*-\s*\d+\s*(?:of|dari)\s*(\d+)\s*\]").captures(&label)?[1]
            .parse::<u64>()
            .ok()
    });
    let last = total.map(|total| total.div_ceil(PER_PAGE).max(1));
    let next = page
        .checked_add(1)
        .filter(|next| last.is_none_or(|last| *next <= last))
        .filter(|next| {
            node.is_some_and(|node| {
                select(node, "a[href]")
                    .into_iter()
                    .filter_map(|link| link.attr("href"))
                    .filter_map(|href| re!(r"[?&]page=([0-9]+)").captures(href))
                    .any(|parts| parts[1].parse::<u64>().ok() == Some(*next))
            })
        });
    json!({"page": page, "per_page": PER_PAGE, "total": total, "last_page": last,
        "has_next": next.is_some(), "next_page": next})
}
