use std::sync::LazyLock;

use chrono::{SecondsFormat, Utc};
use percent_encoding::percent_decode_str;
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use url::Url;

pub(crate) const CAMPUS_BASE: &str = "https://my.cic.ac.id";

macro_rules! re {
    ($pattern:literal) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid regex"));
        &*PATTERN
    }};
}
pub(crate) use re;

pub(crate) fn select<'a>(scope: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    let selector = Selector::parse(css).expect("valid CSS selector");
    scope.select(&selector).collect()
}

pub(crate) fn first<'a>(scope: ElementRef<'a>, css: &str) -> Option<ElementRef<'a>> {
    let selector = Selector::parse(css).expect("valid CSS selector");
    scope.select(&selector).next()
}

pub(crate) fn text(node: ElementRef<'_>) -> String {
    let text = node.text().collect::<String>();
    re!(r"[\t\n\x0B\x0C\r ]+")
        .replace_all(
            text.trim_matches([' ', '\t', '\n', '\r', '\x0B', '\0']),
            " ",
        )
        .into_owned()
}

pub(crate) fn normalize(text: &str) -> String {
    html_escape::decode_html_entities(text)
        .replace('\u{200B}', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn cell_text(node: ElementRef<'_>) -> String {
    normalize(&text(node))
}

pub(crate) fn first_nonempty_text(scope: ElementRef<'_>, selectors: &[&str]) -> Option<String> {
    selectors.iter().find_map(|selector| {
        select(scope, selector)
            .into_iter()
            .map(cell_text)
            .find(|text| !text.is_empty())
    })
}

pub(crate) fn main_content(page: &Html) -> ElementRef<'_> {
    let root = page.root_element();
    [
        ".main-panel .content",
        ".app-wrapper .app-content",
        ".content",
        "body",
    ]
    .into_iter()
    .find_map(|css| first(root, css))
    .unwrap_or(root)
}

pub(crate) fn table_rows(table: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    select(table, "tr")
        .into_iter()
        .filter(|row| {
            row.ancestors()
                .filter_map(ElementRef::wrap)
                .find(|node| node.value().name() == "table")
                == Some(table)
        })
        .collect()
}

pub(crate) fn row_cells(row: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    select(row, "td, th")
        .into_iter()
        .filter(|cell| {
            cell.ancestors()
                .filter_map(ElementRef::wrap)
                .find(|node| matches!(node.value().name(), "tr" | "table"))
                == Some(row)
        })
        .collect()
}

pub(crate) fn form_scope(form: ElementRef<'_>) -> Vec<ElementRef<'_>> {
    let mut nodes = vec![form];
    let parent = form.parent().and_then(ElementRef::wrap);
    if form.child_elements().next().is_some()
        || !parent.is_some_and(|parent| {
            matches!(
                parent.value().name(),
                "table" | "tbody" | "thead" | "tfoot" | "tr"
            )
        })
    {
        return nodes;
    }
    let mut current = Some(form);
    while let Some(node) = current.filter(|node| node.value().name() != "table") {
        for sibling in node.next_siblings().filter_map(ElementRef::wrap) {
            if collect_form_content(sibling, &mut nodes) {
                return nodes;
            }
        }
        current = node.parent().and_then(ElementRef::wrap);
    }
    nodes
}

fn collect_form_content<'a>(node: ElementRef<'a>, nodes: &mut Vec<ElementRef<'a>>) -> bool {
    if node.value().name() == "form" {
        return true;
    }
    if first(node, "form").is_none() {
        nodes.push(node);
        return false;
    }
    node.child_elements()
        .any(|child| collect_form_content(child, nodes))
}

pub(crate) fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

pub(crate) fn resolve_url(reference: &str, base: &str) -> Option<Url> {
    Url::options()
        .base_url(Url::parse(base).ok().as_ref())
        .parse(reference)
        .ok()
}

pub(crate) fn query_parameter(href: &str, name: &str) -> Option<String> {
    let href = html_escape::decode_html_entities(href);
    let query = href.split('#').next()?.split_once('?')?.1;
    let mut value = None;
    for (key, parameter) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == name {
            value = Some(parameter.into_owned());
        } else if key.starts_with(name) && key[name.len()..].starts_with('[') {
            value = None;
        }
    }
    value
}

pub(crate) fn campus_file_path(reference: &str, campus_base: &str) -> Option<String> {
    let reference = reference.trim().split('#').next()?;
    let has_control = |text: &str| text.bytes().any(|byte| byte.is_ascii_control());
    if reference.is_empty() || reference.contains('?') || has_control(reference) {
        return None;
    }

    let absolute =
        reference.starts_with("//") || re!(r"(?i)^[a-z][a-z0-9+.\-]*:").is_match(reference);
    let path = if absolute {
        let parts = re!(r"(?i)^(?:https:)?//([^/]+)(/.*)?$").captures(reference)?;
        let campus = Url::parse(campus_base).ok()?;
        if !parts[1].eq_ignore_ascii_case(campus.host_str()?) {
            return None;
        }
        parts.get(2)?.as_str()
    } else {
        reference
    };

    let decoded = percent_decode_str(path).decode_utf8().ok()?;
    if has_control(&decoded) || re!(r"(?i)%[0-9a-f]{2}").is_match(&decoded) {
        return None;
    }
    let decoded = decoded.replace('\\', "/");
    let mut segments = Vec::new();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            part if part.trim_matches([' ', '.']).is_empty() => return None,
            part => segments.push(part),
        }
    }
    let files = match segments.as_slice() {
        ["portal", "files", files @ ..] => files,
        ["files", files @ ..] if !absolute => files,
        _ => return None,
    };
    if files
        .iter()
        .any(|segment| re!(r"(?i)\.(?:php\d*|phtml|pht|phar|cgi|pl)(?:\.|$)").is_match(segment))
    {
        return None;
    }
    let (filename, directories) = files.split_last()?;
    let allowed = if directories.is_empty() {
        re!(r"(?i)^(?:SOP|Panduan)_.+\.pdf$").is_match(filename)
    } else {
        matches!(
            directories,
            [
                "sap" | "modul" | "latihan" | "soal" | "tugasmhs" | "skkm" | "fotostudent",
                ..
            ] | ["skripsi", "kolokium", ..]
        )
    };
    allowed.then(|| format!("files/{}", files.join("/")))
}

pub(crate) fn valid_email(text: &str) -> bool {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^[a-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*@(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z](?:[a-z0-9-]*[a-z0-9])?$")
            .expect("valid email regex")
    });
    text.len() <= 254
        && text
            .split_once('@')
            .is_some_and(|(local, _)| local.len() <= 64)
        && EMAIL.is_match(text)
}

pub(crate) fn cloudflare_email(scope: ElementRef<'_>) -> Option<String> {
    select(
        scope,
        "[data-cfemail], [href*='/cdn-cgi/l/email-protection']",
    )
    .into_iter()
    .find_map(|node| {
        let encoded = node.attr("data-cfemail").or_else(|| {
            node.attr("href")?
                .split_once('#')
                .map(|(_, fragment)| fragment)
        })?;
        decode_cloudflare_email(encoded)
    })
}

pub(crate) fn decode_cloudflare_email(encoded: &str) -> Option<String> {
    let bytes = hex::decode(encoded.trim()).ok()?;
    let (key, bytes) = bytes.split_first()?;
    let email = String::from_utf8(bytes.iter().map(|byte| key ^ byte).collect()).ok()?;
    valid_email(&email).then_some(email)
}
