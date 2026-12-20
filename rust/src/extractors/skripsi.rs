use std::collections::{HashMap, HashSet};

use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};

use crate::config::portal::{PortalConfig, PortalThesisThresholdsConfig};

use super::common::{
    campus_file_path, cell_text, first, main_content, normalize, re, row_cells, select, timestamp,
};
use super::krs_page::label_key;
use super::{ExtractionError, ensure_not_login};

const IDENTITY_KEYS: [&str; 6] = [
    "fakultas",
    "programstudi",
    "prodi",
    "nim",
    "nama",
    "namamahasiswa",
];

pub fn extract(
    simasita: &str,
    status_html: Option<&str>,
    config: &PortalConfig,
) -> Result<Value, ExtractionError> {
    ensure_not_login(simasita)?;
    let mut data = parse_simasita_page(simasita, config);
    data["status"] = if let Some(html) = status_html {
        ensure_not_login(html)?;
        parse_skripsi_status_page(html, &config.base_url)
    } else {
        json!({"state": "unknown", "message": null, "raw_sections": [], "available": false})
    };
    data["extracted_at"] = json!(timestamp());
    Ok(data)
}

pub fn parse_simasita_page(html: &str, config: &PortalConfig) -> Value {
    let page = Html::parse_document(html);
    let content = main_content(&page);
    let student = student(content);
    let (thesis, exam) = requirements(content);
    let (thresholds, sources) = thresholds(
        &thesis
            .iter()
            .chain(&exam)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
        &config.thesis.default_thresholds,
    );
    let count = sources
        .as_object()
        .expect("source object")
        .values()
        .filter(|value| *value == "portal")
        .count();
    json!({
        "found": !thesis.is_empty() || !student["nim"].is_null(),
        "title": title(content, ".card .header h4.title, .card .header .title"),
        "student": student,
        "requirements": {"thesis": thesis, "exam": exam},
        "thresholds": thresholds,
        "threshold_sources": sources,
        "threshold_source": match count { 0 => "default", 5 => "portal", _ => "partial" },
        "documents": documents(content, &config.base_url),
    })
}

pub fn parse_skripsi_status_page(html: &str, campus_base: &str) -> Value {
    let page = Html::parse_document(html);
    let content = main_content(&page);
    let message = title(content, "table.table-hover h3");
    let (state, sections) = if message
        .as_deref()
        .is_some_and(|message| re!(r"(?i)tidak\s+mengambil").is_match(message))
    {
        ("not_enrolled", vec![])
    } else {
        let sections = raw_sections(content, campus_base);
        (
            if message.is_some() || !sections.is_empty() {
                "active_unparsed"
            } else {
                "unknown"
            },
            sections,
        )
    };
    json!({"state": state, "message": message, "raw_sections": sections, "available": true})
}

fn title(node: ElementRef<'_>, selector: &str) -> Option<String> {
    first(node, selector)
        .map(cell_text)
        .filter(|text| !text.is_empty())
}

fn student(content: ElementRef<'_>) -> Value {
    let mut values = HashMap::new();
    for row in select(content, "tr") {
        let cells = row_cells(row);
        let [label, colon, value] = cells.as_slice() else {
            continue;
        };
        if cell_text(*colon) != ":" {
            continue;
        }
        let value = cell_text(*value);
        if !value.is_empty() && value != "-" {
            values.entry(label_key(&cell_text(*label))).or_insert(value);
        }
    }
    let raw = values.get("programstudi").or_else(|| values.get("prodi"));
    let (program, level) = raw.map_or((None, None), |raw| {
        let level = if re!(r"(?i)\b(?:strata\s*-?\s*(?:1|satu|i)\b|S\s*-?\s*1\b)").is_match(raw) {
            Some("S1")
        } else if re!(r"(?i)\b(?:diploma\s*-?\s*(?:3|iii|tiga)\b|D\s*-?\s*(?:3|III)\b)")
            .is_match(raw)
        {
            Some("D3")
        } else {
            None
        };
        let program =
            re!(r"(?i)\s*[-–]\s*(?:strata|diploma|S\s*-?\s*1\b|D\s*-?\s*3\b|D\s*-?\s*III\b).*$")
                .replace(raw, "");
        (
            Some(if program.trim().is_empty() {
                raw.clone()
            } else {
                program.trim().to_owned()
            }),
            level,
        )
    });
    json!({"faculty": values.get("fakultas"), "program": program, "program_raw": raw,
        "jenjang": level, "nim": values.get("nim"), "name": values.get("nama").or_else(|| values.get("namamahasiswa"))})
}

fn requirements(content: ElementRef<'_>) -> (Vec<String>, Vec<String>) {
    let chrome =
        Selector::parse(".sidebar, .navbar, .dropdown-menu, .nav, nav, header, footer, .footer")
            .expect("valid selector");
    let mut thesis = Vec::new();
    let mut exam = Vec::new();
    for (index, (list, items)) in select(content, "ul")
        .into_iter()
        .filter_map(|list| {
            let ancestors = || list.ancestors().filter_map(ElementRef::wrap);
            if !ancestors().any(|node| {
                node.value()
                    .has_class("card", scraper::CaseSensitivity::CaseSensitive)
            }) || ancestors().any(|node| chrome.matches(&node))
            {
                return None;
            }
            let items: Vec<_> = select(list, "li")
                .into_iter()
                .map(cell_text)
                .filter(|item| !item.is_empty())
                .collect();
            (!items.is_empty()).then_some((list, items))
        })
        .enumerate()
    {
        let mut pieces = Vec::new();
        for sibling in list.prev_siblings() {
            if let Some(element) = ElementRef::wrap(sibling) {
                if matches!(element.value().name(), "ul" | "ol" | "table") {
                    break;
                }
                pieces.push(element.text().collect::<String>());
            } else if let Some(text) = sibling.value().as_text() {
                pieces.push(text.to_string());
            }
        }
        pieces.reverse();
        let heading = normalize(&pieces.join(" "));
        if re!(r"(?i)ujian|sidang").is_match(&heading) || (heading.is_empty() && index > 0) {
            exam.extend(items);
        } else {
            thesis.extend(items);
        }
    }
    (thesis, exam)
}

fn thresholds(text: &str, defaults: &PortalThesisThresholdsConfig) -> (Value, Value) {
    let integer = |regex: &regex::Regex| {
        regex
            .captures(text)
            .and_then(|parts| parts[1].parse::<u64>().ok())
    };
    let d3 = integer(re!(
        r"(?i)minimal\s+(\d+)\s+sks\s+untuk\s+D\s*-?\s*(?:3|III)\b"
    ));
    let s1 = integer(re!(r"(?i)minimal\s+(\d+)\s+sks\s+untuk\s+S\s*-?\s*1\b"));
    let ipk = re!(r"(?i)IPK\s+minimal\s+(\d+(?:[.,]\d+)?)")
        .captures(text)
        .and_then(|parts| parts[1].replace(',', ".").parse::<f64>().ok());
    let max_d = integer(re!(r"(?i)Maksimal\s+(\d+)\s+Nilai.*?\bD\b"));
    let no_e = re!(r"(?i)tidak\s+(?:boleh\s+)?memiliki\s+nilai\s+E\b").is_match(text);
    let source = |present| if present { "portal" } else { "default" };
    (
        json!({
            "min_sks": {"D3": d3.unwrap_or(u64::from(*defaults.min_sks.get("D3").unwrap_or(&90))),
                "S1": s1.unwrap_or(u64::from(*defaults.min_sks.get("S1").unwrap_or(&120)))},
            "min_ipk": ipk.unwrap_or(defaults.min_ipk), "max_d": max_d.unwrap_or(u64::from(defaults.max_d)), "allow_e": !no_e && defaults.allow_e
        }),
        json!({"min_sks_d3": source(d3.is_some()), "min_sks_s1": source(s1.is_some()),
        "min_ipk": source(ipk.is_some()), "max_d": source(max_d.is_some()), "allow_e": source(no_e)}),
    )
}

fn documents(content: ElementRef<'_>, campus_base: &str) -> Vec<Value> {
    let mut paths = HashSet::new();
    select(content, "a[href]")
        .into_iter()
        .filter_map(|link| {
            let href = link.attr("href")?.trim();
            if !href.to_ascii_lowercase().ends_with(".pdf") {
                return None;
            }
            let path = campus_file_path(href, campus_base)?;
            if !paths.insert(path.clone()) {
                return None;
            }
            let filename = path.rsplit('/').next()?;
            let label = first(link, "button[title]")
                .and_then(|button| button.attr("title"))
                .map(normalize)
                .filter(|label| !label.is_empty())
                .or_else(|| {
                    let label = cell_text(link);
                    (!label.is_empty()).then_some(label)
                })
                .unwrap_or_else(|| {
                    re!(r"[_\s]+")
                        .replace_all(
                            filename.rsplit_once('.').map_or(filename, |(stem, _)| stem),
                            " ",
                        )
                        .trim()
                        .to_owned()
                });
            Some(json!({"label": label, "path": path, "filename": filename}))
        })
        .collect()
}

fn raw_sections(content: ElementRef<'_>, campus_base: &str) -> Vec<Value> {
    let card = Selector::parse(".card").expect("valid selector");
    select(content, ".card, table").into_iter().filter_map(|node| {
        if node.value().name() == "table" && node.ancestors().filter_map(ElementRef::wrap).any(|parent| card.matches(&parent)) { return None; }
        let fields: Vec<_> = select(node, "tr").into_iter().filter_map(|row| {
            let values: Vec<_> = row_cells(row).into_iter().map(cell_text).filter(|text| text != ":").collect();
            let [label, value] = values.as_slice() else { return None };
            (!label.is_empty() && !value.is_empty() && !IDENTITY_KEYS.contains(&label_key(label).as_str()))
                .then(|| json!({"label": label, "value": value}))
        }).collect();
        let links: Vec<_> = select(node, "a[href]").into_iter().filter_map(|link| {
            let mut label = cell_text(link);
            if label.is_empty() {
                label = first(link, "[title]").and_then(|node| node.attr("title")).map_or_else(String::new, normalize);
            }
            let path = campus_file_path(link.attr("href")?, campus_base);
            (!label.is_empty() || path.is_some()).then(|| json!({"label": label, "path": path}))
        }).collect();
        let mut names = HashSet::new();
        let fields_names: Vec<_> = select(node, "input[name], select[name], textarea[name]").into_iter()
            .filter_map(|field| field.attr("name")).filter(|name| !name.is_empty() && names.insert(*name)).collect();
        (!fields.is_empty() || !links.is_empty() || !fields_names.is_empty()).then(|| json!({
            "title": title(node, ".header .title, h3, h4, h5"), "fields": fields, "links": links, "form_fields": fields_names
        }))
    }).collect()
}
