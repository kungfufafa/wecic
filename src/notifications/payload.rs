use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Critical,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotificationPayload {
    #[serde(rename = "type")]
    pub kind: String,
    pub dataset: Option<String>,
    pub record_key: Option<String>,
    pub dedupe_key: String,
    pub title: String,
    pub body: Option<String>,
    pub url: Option<String>,
    pub urgency: Urgency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNotification {
    pub id: u64,
    pub payload: NotificationPayload,
}

pub(super) fn dedupe(parts: &[&str]) -> String {
    hex::encode(Sha256::digest(parts.join("\0")))
}

pub(super) fn internal_url(url: &str) -> Option<String> {
    (url.starts_with('/') && !url.starts_with("//") && !url.contains('\\'))
        .then(|| url.chars().take(512).collect())
}
