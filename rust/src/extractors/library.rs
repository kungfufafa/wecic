use std::collections::HashSet;

use scraper::Html;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use url::Url;

use crate::config::portal::{PortalConfig, PortalLibraryLinkConfig};

use super::common::{cell_text, first, main_content, re, select, timestamp};
use super::{ExtractionError, ensure_not_login};

pub const REPOSITORY_ROUTE: &str = "/library/theses";

pub fn extract(html: &str, config: &PortalConfig) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html, config))
}

pub fn parse(html: &str, config: &PortalConfig) -> Value {
    let page = Html::parse_document(html);
    let content = main_content(&page);
    let portal = Url::parse(&config.base_url).ok();
    let mut cards = select(content, ".col-lg-6 > .card");
    if cards.is_empty() {
        cards = select(content, ".card");
    }
    let mut seen = HashSet::new();
    let links: Vec<_> = cards
        .into_iter()
        .filter_map(|card| {
            let title = cell_text(first(card, ".card-header h6, .card-header .title, h6")?);
            let anchor = first(card, ".col-auto > a[href]").or_else(|| first(card, "a[href]"))?;
            let href = anchor.attr("href")?.trim();
            if title.is_empty() || href.is_empty() || href == "#" {
                return None;
            }
            let (url, route, host, requires_account) =
                if re!(r"(?i)[?&]act=repositori\b").is_match(href) {
                    (None, Some(REPOSITORY_ROUTE), None, false)
                } else {
                    let parsed = Url::parse(href).ok()?;
                    let host = parsed.host_str()?;
                    if !matches!(parsed.scheme(), "https" | "http")
                        || Some(host) == portal.as_ref().and_then(Url::host_str)
                    {
                        return None;
                    }
                    (
                        Some(href),
                        None,
                        Some(host.to_owned()),
                        re!(r"(?i)\b(?:e-?book|digido)\b").is_match(&title),
                    )
                };
            let key = link_key(route.unwrap_or(href));
            seen.insert(key.clone())
                .then(|| link(key, &title, url, route, host, requires_account))
        })
        .collect();
    let found = !links.is_empty();
    let links = if found {
        links
    } else {
        fallback_links(&config.library.fallback_links)
    };
    json!({
        "found": found,
        "links": links,
        "source": if found { "portal" } else { "config" },
        "extracted_at": timestamp(),
    })
}

pub fn fallback_links(config: &[PortalLibraryLinkConfig]) -> Vec<Value> {
    config
        .iter()
        .map(|entry| {
            let route = entry.internal_route.as_deref();
            let url = entry.url.as_deref().map(str::trim);
            let host = url.and_then(|url| Url::parse(url).ok()?.host_str().map(str::to_owned));
            link(
                link_key(route.or(url).unwrap_or_default()),
                &entry.title,
                if route.is_some() { None } else { url },
                route,
                host,
                entry.requires_account,
            )
        })
        .collect()
}

fn link(
    key: String,
    title: &str,
    url: Option<&str>,
    route: Option<&str>,
    host: Option<String>,
    requires_account: bool,
) -> Value {
    json!({
        "key": key,
        "title": title,
        "url": url,
        "host": host,
        "is_internal": route.is_some(),
        "internal_route": route,
        "requires_account": requires_account,
    })
}

fn link_key(target: &str) -> String {
    let digest = Sha1::digest(target.trim().trim_end_matches('/').to_ascii_lowercase());
    hex::encode(&digest[..6])
}
