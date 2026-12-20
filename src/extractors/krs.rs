use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use scraper::{ElementRef, Html};
use serde_json::{Value, json};

use super::common::main_content;
use super::common::{
    cell_text, first, form_scope, normalize, query_parameter, re, select, timestamp,
};
use super::dates::{date_matches_with_offsets, today_wib};
use super::krs_page::{
    LabelledRow, academic_year, classify_status, course_totals, dpa_from_rows, first_integer,
    is_grade_table, labelled_rows, nullable_value, parse_course_table,
};
use super::portal_context::{notice, parse_academic_period};
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html))
}

pub fn parse(html: &str) -> Value {
    parse_at(html, today_wib())
}

pub fn parse_at(html: &str, today: NaiveDate) -> Value {
    let page = Html::parse_document(html);
    let content = main_content(&page);
    let rows = labelled_rows(content);
    let mut by_key = HashMap::new();
    for row in &rows {
        by_key.entry(row.key.as_str()).or_insert(row.cell);
    }
    let title = select(content, "h4")
        .into_iter()
        .map(cell_text)
        .find(|title| {
            re!(r"(?i)kartu\s+rencana\s+studi|krs\s+online").is_match(title)
                && !re!(r"(?i)^periode\b").is_match(title)
        });
    let value = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| by_key.get(key))
            .and_then(|cell| nullable_value(&cell_text(*cell)))
    };
    let year = value(&["thakademik", "tahunakademik"])
        .as_deref()
        .and_then(academic_year);
    let academic_period = title
        .as_deref()
        .and_then(parse_academic_period)
        .or_else(|| {
            parse_academic_period(&format!(
                "T.A {} {}",
                year.as_deref()?,
                title.as_deref().unwrap_or_default()
            ))
        })
        .map(|mut period| {
            period["source"] = json!("credit");
            period
        });
    let dpa = dpa_from_rows(&rows);
    let status_cell = by_key
        .get("statuskrsonline")
        .or_else(|| by_key.get("statuskrs"));
    let status = status_cell
        .and_then(|cell| status_text(*cell, dpa.as_ref().and_then(|dpa| dpa["name"].as_str())));
    let table = select(content, "table")
        .into_iter()
        .filter(|table| !is_grade_table(*table))
        .find_map(parse_course_table);
    let found = title.is_some() || status_cell.is_some() || table.is_some();
    let (mut courses, footer) = table.map_or_else(
        || (Vec::new(), Vec::new()),
        |table| (table.courses, table.footer),
    );
    for course in &mut courses {
        course
            .as_object_mut()
            .expect("course row is an object")
            .remove("status");
    }
    let footer_number = |prefix: &str| {
        footer
            .iter()
            .find(|(label, _)| label.starts_with(prefix))
            .and_then(|(_, text)| first_integer(text))
    };
    let periods = periods(content, &rows);
    let primary = periods
        .iter()
        .find(|period| period["kind"] == "perwalian_perbaikan")
        .or_else(|| periods.first());
    let registration = registration_form(content);
    json!({
        "found": found,
        "academic_period": academic_period,
        "student": {
            "faculty": value(&["fakultas"]), "program": value(&["programstudi", "prodi"]),
            "academic_year": year, "nim": value(&["nim"]), "name": value(&["nama", "namamahasiswa"]),
        },
        "period": primary.map(|period| json!({"start": period["start"], "end": period["end"]})),
        "periods": periods,
        "notice": notice(content, "krs_period", today),
        "notice_text": first(content, "td[colspan='3'] > center").and_then(|node| nullable_value(&cell_text(node))),
        "status": classify_status(status.as_deref()),
        "dpa": dpa,
        "courses": courses,
        "totals": course_totals(&courses, footer_number("totalmatakuliah"), footer_number("totalsks")),
        "print_available": first(content, "a[href*='cetakkrs/print.php']").is_some(),
        "registration_form_detected": registration.is_some(),
        "registration_form": registration,
        "extracted_at": timestamp(),
    })
}

fn status_text(cell: ElementRef<'_>, dpa: Option<&str>) -> Option<String> {
    for selector in ["span.blink b > i > font", "b > i > font"] {
        if let Some(text) = first(cell, selector)
            .map(cell_text)
            .filter(|text| !text.is_empty())
        {
            return Some(text);
        }
    }
    let mut text = cell_text(first(cell, "span.blink").unwrap_or(cell));
    for control in select(cell, "a, button") {
        text = text.replace(&cell_text(control), "");
    }
    let head = text.split("=>").next().unwrap_or_default();
    let head = re!(r"(?i)^\s*status\s+krs(?:\s+online)?\s*:?\s*").replace(head, "");
    let text = if let Some(name) = dpa {
        let pattern = regex::RegexBuilder::new(&regex::escape(name))
            .case_insensitive(true)
            .build()
            .expect("escaped lecturer name");
        normalize(&pattern.replace_all(&head, ""))
    } else {
        normalize(&head)
    };
    (!text.is_empty()).then_some(text)
}

fn periods(content: ElementRef<'_>, rows: &[LabelledRow<'_>]) -> Vec<Value> {
    let row_sources = rows
        .iter()
        .filter(|row| row.key.starts_with("periode"))
        .map(|row| ("table_row", row.label.as_str(), cell_text(row.cell)));
    let title_sources = select(content, "h4")
        .into_iter()
        .map(cell_text)
        .filter(|text| re!(r"(?i)^periode\b").is_match(text))
        .map(|text| ("title", "", text));
    let notice_sources = select(content, "marquee")
        .into_iter()
        .map(cell_text)
        .filter(|text| !text.is_empty())
        .map(|text| ("notice", "", text));
    let mut seen = HashSet::new();
    let mut periods = Vec::new();
    for (source, label, text) in row_sources.chain(title_sources).chain(notice_sources) {
        let text = normalize(&text);
        let mut previous_end = 0;
        for (start, end, offset) in date_matches_with_offsets(&text) {
            let Some(end) = end else { continue };
            let context = format!("{label} {}", &text[previous_end..offset]);
            previous_end = offset;
            let (kind, label) = if re!(r"(?i)her.?regis").is_match(&context)
                && !re!(r"(?i)perbaikan").is_match(&context)
            {
                ("her_registrasi", "Her-registrasi & pengisian KRS")
            } else if re!(r"(?i)perbaikan|perwalian").is_match(&context) {
                ("perwalian_perbaikan", "Perwalian & perbaikan KRS")
            } else {
                ("krs", "Pengisian KRS")
            };
            if seen.insert((kind, start, end)) {
                periods.push(json!({
                    "kind": kind, "start": start.to_string(), "end": end.to_string(),
                    "label": label, "source": "credit", "source_ref": source,
                }));
            }
        }
    }
    periods
}

fn registration_form(content: ElementRef<'_>) -> Option<Value> {
    let forms: Vec<_> = select(content, "form")
        .into_iter()
        .map(|form| (form, form_scope(form)))
        .collect();
    let descriptors: Vec<_> = forms
        .iter()
        .filter(|(form, _)| !ignored_form(*form))
        .map(|(form, scope)| describe_form(*form, scope))
        .collect();
    let control_count = select(content, "select, textarea, input, button")
        .into_iter()
        .filter(|control| {
            if !choice_or_submit(*control) {
                return false;
            }
            let owner = control
                .ancestors()
                .filter_map(ElementRef::wrap)
                .find(|node| node.value().name() == "form")
                .or_else(|| {
                    forms
                        .iter()
                        .find(|(_, scope)| {
                            control
                                .ancestors()
                                .filter_map(ElementRef::wrap)
                                .chain(std::iter::once(*control))
                                .any(|node| scope.contains(&node))
                        })
                        .map(|(form, _)| *form)
                });
            !owner.is_some_and(ignored_form)
        })
        .count();
    (!descriptors.is_empty() || control_count != 0)
        .then(|| json!({"forms": descriptors, "control_count": control_count}))
}

fn ignored_form(form: ElementRef<'_>) -> bool {
    let action = form.attr("action").unwrap_or_default().to_ascii_lowercase();
    action.contains("loginact.php") || action.contains("kuesionerform")
}

fn choice_or_submit(control: ElementRef<'_>) -> bool {
    let kind = control
        .attr("type")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match control.value().name() {
        "select" | "textarea" => true,
        "input" => matches!(kind.as_str(), "checkbox" | "radio" | "submit" | "image"),
        "button" => kind == "submit",
        _ => false,
    }
}

fn describe_form(form: ElementRef<'_>, scope: &[ElementRef<'_>]) -> Value {
    let mut names = Vec::new();
    let mut option_count = 0;
    for node in scope.iter().flat_map(ElementRef::descendent_elements) {
        match node.value().name() {
            "option" => option_count += 1,
            "input" | "select" | "textarea" | "button" => {
                if let Some(name) = node
                    .attr("name")
                    .map(str::trim)
                    .filter(|name| !name.is_empty() && !names.contains(name))
                {
                    names.push(name);
                }
                if node.value().name() == "input"
                    && node.attr("type").is_some_and(|kind| {
                        kind.eq_ignore_ascii_case("checkbox") || kind.eq_ignore_ascii_case("radio")
                    })
                {
                    option_count += 1;
                }
            }
            _ => {}
        }
    }
    let method = form
        .attr("method")
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    json!({
        "action": form.attr("action").and_then(redacted_action),
        "method": if method.is_empty() || method == "0" { "GET" } else { &method },
        "field_names": names, "option_count": option_count,
    })
}

fn redacted_action(action: &str) -> Option<String> {
    let action = html_escape::decode_html_entities(action);
    let action = action.trim();
    if action.is_empty() {
        return None;
    }
    let without_fragment = action.split('#').next()?;
    let (path, query) = without_fragment
        .split_once('?')
        .unwrap_or((without_fragment, ""));
    let path = re!(r"(?i)^[a-z][a-z0-9+.\-]*:").replace(path, "");
    let path = if let Some(authority) = path.strip_prefix("//") {
        authority.find('/').map_or("", |start| &authority[start..])
    } else {
        &path
    };
    let mut fields = url::form_urlencoded::Serializer::new(String::new());
    let mut seen = HashSet::new();
    for (key, _) in url::form_urlencoded::parse(query.as_bytes()) {
        if matches!(key.as_ref(), "mod" | "act")
            && seen.insert(key.clone())
            && let Some(value) = query_parameter(action, &key)
        {
            fields.append_pair(&key, &value);
        }
    }
    let query = fields.finish();
    Some(if query.is_empty() {
        path.into()
    } else {
        format!("{path}?{query}")
    })
}
