use std::collections::HashSet;

use chrono::NaiveDate;
use scraper::{ElementRef, Html};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;

use super::common::{
    campus_file_path, cell_text, first, first_nonempty_text, main_content, normalize,
    query_parameter, re, select, timestamp,
};
use super::dates::{date_matches, iso_date, today_wib};
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str, config: &PortalConfig) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    let context = parse(html, config);
    if context["academic_period"].is_null()
        && context["sidebar_menu"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return Err(ExtractionError::MissingPortalContext);
    }
    Ok(context)
}

pub fn parse(html: &str, config: &PortalConfig) -> Value {
    parse_with_context(html, &config.base_url, today_wib())
}

pub fn parse_with_context(html: &str, campus_base: &str, today: NaiveDate) -> Value {
    let page = Html::parse_document(html);
    let root = page.root_element();
    let content = main_content(&page);
    let server_label = first(root, ".sidebar .logo a.simple-text").map(cell_text);
    let server_date = server_label.as_deref().and_then(iso_date);
    let mut brands = select(root, ".navbar-header a.navbar-brand");
    if brands.is_empty() {
        brands = select(root, "a.navbar-brand");
    }
    let period = brands.into_iter().find_map(|brand| {
        let mut period = parse_academic_period(&cell_text(brand))?;
        period["source"] = json!("dashboard");
        Some(period)
    });
    json!({
        "academic_period": period,
        "server_date": server_date,
        "server_date_label": server_date.and(server_label),
        "guide_links": guide_links(root, campus_base),
        "questionnaire": questionnaire(content),
        "notice": notice(content, "auto", today),
        "sidebar_menu": sidebar_menu(root),
        "extracted_at": timestamp(),
    })
}

pub fn parse_academic_period(text: &str) -> Option<Value> {
    let text = normalize(text);
    let years = re!(r"(?i)T\.\s?A\.?\s*([0-9]{4})\s*/\s*([0-9]{4})").captures(&text)?;
    let year = format!("{}/{}", &years[1], &years[2]);
    let term = re!(r"(?i)SEMESTER\s+(GANJIL|GENAP)\b")
        .captures(&text)
        .map(|captures| {
            if captures[1].eq_ignore_ascii_case("ganjil") {
                "Ganjil"
            } else {
                "Genap"
            }
        });
    let label = term.map_or_else(
        || format!("T.A {year}"),
        |term| format!("T.A {year} Semester {term}"),
    );
    Some(json!({"label": label, "academic_year": year, "term": term.map(str::to_ascii_lowercase)}))
}

fn guide_links(root: ElementRef<'_>, campus_base: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    select(root, ".navbar .dropdown-menu a[href]").into_iter().filter_map(|link| {
        let href = link.attr("href")?.trim();
        let before_fragment = href.split('#').next()?;
        if !before_fragment.to_ascii_lowercase().ends_with(".pdf") {
            return None;
        }
        let path = campus_file_path(href, campus_base)?;
        if !seen.insert(path.clone()) {
            return None;
        }
        let filename = path.rsplit('/').next()?;
        let label = cell_text(link);
        Some(json!({"label": if label.is_empty() { filename } else { &label }, "path": path, "filename": filename}))
    }).collect()
}

fn questionnaire(content: ElementRef<'_>) -> Value {
    let Some(form) = first(content, "form[action*='kuesioner']")
        .or_else(|| first(content, ".popup-wrapper form.popup-form"))
    else {
        return json!({"available": false, "title": null, "academic_year": null, "description": null, "details": []});
    };
    let title = first_nonempty_text(form, &["h4 center", "h4", "h3", "h2"]);
    let academic_year = title.as_deref().and_then(|title| {
        let parts = re!(r"(?i)Tahun\s+Akademik\s+([0-9]{4})\s*/\s*([0-9]{4})").captures(title)?;
        Some(format!("{}/{}", &parts[1], &parts[2]))
    });
    let details: Vec<_> = select(form, "p[align='justify']")
        .into_iter()
        .map(cell_text)
        .filter(|paragraph| !paragraph.is_empty())
        .collect();
    let description = first_nonempty_text(form, &["h5"]).or_else(|| details.first().cloned());
    json!({
        "available": true,
        "title": title.as_deref().unwrap_or("Kuesioner Pemahaman VMTS"),
        "academic_year": academic_year,
        "description": description,
        "details": details,
    })
}

pub(crate) fn notice(content: ElementRef<'_>, kind: &str, today: NaiveDate) -> Option<Value> {
    let text = first_nonempty_text(content, &["marquee"])?;
    let text = re!(r"\.(?:\s*\.)+$").replace(&text, ".");
    let kind = if kind != "auto" {
        kind
    } else if re!(r"(?i)pembayaran|bayar|tagihan|\bukt\b|keuangan|lunas").is_match(&text) {
        "payment"
    } else if re!(r"(?i)absen|presensi|kehadiran").is_match(&text) {
        "attendance"
    } else {
        "general"
    };
    let mut seen = HashSet::new();
    let dates: Vec<_> = date_matches(&text)
        .into_iter()
        .flat_map(|(start, end)| [Some(start), end].into_iter().flatten())
        .filter(|date| seen.insert(*date))
        .collect();
    Some(json!({
        "text": text,
        "dates": dates.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "is_future": dates.iter().any(|date| *date >= today),
        "kind": kind,
    }))
}

fn sidebar_menu(root: ElementRef<'_>) -> Vec<Value> {
    select(root, ".sidebar .nav > li")
        .into_iter()
        .filter_map(|item| {
            if first(item, "form[action*='loginact']").is_some() {
                return Some(json!({"label": "SiPANDAI", "href_act": null}));
            }
            let link = first(item, "a[href]")?;
            let label = cell_text(first(link, "p").unwrap_or(link));
            let act = query_parameter(link.attr("href")?, "act")
                .map(|act| act.trim().to_owned())
                .filter(|act| !act.is_empty());
            (!label.is_empty()).then(|| json!({"label": label, "href_act": act}))
        })
        .collect()
}
