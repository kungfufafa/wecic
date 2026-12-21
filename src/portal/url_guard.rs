use super::PortalError;
use crate::config::portal::PortalConfig;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use regex::Regex;
use reqwest::Url;
use std::sync::LazyLock;

const CAMPUS_DIRECTORIES: &[&str] = &[
    "sap",
    "modul",
    "latihan",
    "soal",
    "tugasmhs",
    "skkm",
    "fotostudent",
    "skripsi/kolokium",
];
pub(super) const RFC3986_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
static SERVER_SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:php[0-9]*|phtml|pht|phar|cgi|pl)(?:\.|$)").unwrap());
static ROOT_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:SOP|Panduan)_.+\.pdf$").unwrap());
static ENCODED_BYTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)%[0-9a-f]{2}").unwrap());
static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.\-]*:").unwrap());

#[derive(Clone)]
pub struct PortalUrlGuard {
    base: Url,
}

impl PortalUrlGuard {
    pub fn new(config: &PortalConfig) -> Result<Self, PortalError> {
        let guard = Self::parse(&config.base_url)?;
        if guard.base.scheme() != "https" {
            return Err(PortalError::InvalidConfiguration);
        }
        Ok(guard)
    }

    pub(super) fn parse(base: &str) -> Result<Self, PortalError> {
        let base = Url::parse(base).map_err(|_| PortalError::InvalidConfiguration)?;
        if base.host().is_none() || !base.username().is_empty() || base.password().is_some() {
            return Err(PortalError::InvalidConfiguration);
        }
        Ok(Self { base })
    }

    pub fn assert_allowed(&self, url: &Url) -> Result<(), PortalError> {
        if url.origin() != self.base.origin()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(PortalError::InvalidUrl);
        }
        Ok(())
    }

    pub fn resolve(&self, action: &str, reference: &Url) -> Result<Url, PortalError> {
        self.assert_allowed(reference)?;
        let decoded = html_escape::decode_html_entities(action);
        let url = match decoded.trim() {
            "" | "#" => reference.clone(),
            value if !has_controls(value) && !value.contains('\\') => {
                reference.join(value).map_err(|_| PortalError::InvalidUrl)?
            }
            _ => return Err(PortalError::InvalidUrl),
        };
        self.assert_allowed(&url)?;
        Ok(url)
    }

    pub fn campus_file_url(&self, reference: &str) -> Option<Url> {
        let reference = reference.trim().split('#').next()?;
        if reference.is_empty() || reference.contains('?') || has_controls(reference) {
            return None;
        }
        let absolute = reference.starts_with("//") || SCHEME.is_match(reference);
        let parsed;
        let path = if absolute {
            parsed = if reference.starts_with("//") {
                self.base.join(reference).ok()?
            } else {
                Url::parse(reference).ok()?
            };
            self.assert_allowed(&parsed).ok()?;
            parsed.path()
        } else {
            reference
        };
        let decoded = percent_decode_str(path).decode_utf8().ok()?;
        if ENCODED_BYTE.is_match(&decoded) || has_controls(&decoded) {
            return None;
        }
        let normalized = decoded.replace('\\', "/");
        let mut segments = Vec::new();
        for segment in normalized.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                segment if segment.trim_matches([' ', '.']).is_empty() => return None,
                segment => segments.push(segment),
            }
        }
        let files = match segments.as_slice() {
            ["portal", "files", rest @ ..] => rest,
            ["files", rest @ ..] if !absolute => rest,
            _ => return None,
        };
        let (file, parents) = files.split_last()?;
        if files.iter().any(|segment| SERVER_SCRIPT.is_match(segment)) {
            return None;
        }
        let directory = parents.join("/");
        if parents.is_empty() {
            if !ROOT_FILE.is_match(file) {
                return None;
            }
        } else if !CAMPUS_DIRECTORIES.iter().any(|allowed| {
            directory == *allowed
                || directory
                    .strip_prefix(allowed)
                    .is_some_and(|tail| tail.starts_with('/'))
        }) {
            return None;
        }
        let mut url = self.base.clone();
        url.set_query(None);
        url.set_fragment(None);
        let path = files
            .iter()
            .map(|segment| utf8_percent_encode(segment, RFC3986_ENCODE_SET).to_string())
            .collect::<Vec<_>>()
            .join("/");
        url.set_path(&format!("/portal/files/{path}"));
        Some(url)
    }

    pub fn assert_campus_file_url(&self, reference: &str) -> Result<Url, PortalError> {
        self.campus_file_url(reference)
            .ok_or(PortalError::InvalidUrl)
    }
}

fn has_controls(value: &str) -> bool {
    value.bytes().any(|byte| byte.is_ascii_control())
}
