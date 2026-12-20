use std::collections::{BTreeMap, BTreeSet};

use laravel::config::Section;
use laravel::queue::{Queueable, job};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{params_hash, record_broadcast, stable_hash};
use crate::portal::{PortalClient, PortalSessionManager};

/// Crawl-heavy datasets ordered after fast single-page datasets.
const CRAWL_DOMAINS: &[&str] = &["assignments", "grades", "attendance"];

/// Refreshes one or more portal datasets for an active session.
///
/// Mirrors `App\Jobs\RefreshPortalDataJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct RefreshPortalDataJob {
    pub session_token: String,
    pub domains: Vec<String>,
    pub params: BTreeMap<String, Value>,
    pub force: bool,
}

impl RefreshPortalDataJob {
    pub const MIN_TIMEOUT: u64 = 120;
    pub const MAX_TIMEOUT: u64 = 600;
    pub const SECONDS_PER_DATASET: u64 = 75;

    #[must_use]
    pub fn new(session_token: impl Into<String>, domains: Vec<String>) -> Self {
        Self::with_params(session_token, domains, BTreeMap::new(), false)
    }

    #[must_use]
    pub fn with_params(
        session_token: impl Into<String>,
        domains: Vec<String>,
        params: BTreeMap<String, Value>,
        force: bool,
    ) -> Self {
        Self {
            session_token: session_token.into(),
            domains,
            params,
            force,
        }
    }

    /// Returns normalized, deduplicated domains ordered with fast datasets before crawl datasets.
    #[must_use]
    pub fn ordered_domains(&self, config: &PortalConfig) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut fast = Vec::new();
        let mut crawl = Vec::new();

        for domain in &self.domains {
            let trimmed = domain.trim();
            if trimmed.is_empty()
                || !config.datasets.contains_key(trimmed)
                || !seen.insert(trimmed.to_owned())
            {
                continue;
            }
            if CRAWL_DOMAINS.contains(&trimmed) {
                crawl.push(trimmed.to_owned());
            } else {
                fast.push(trimmed.to_owned());
            }
        }

        fast.extend(crawl);
        fast
    }

    /// Dynamic timeout calculation matching PHP `RefreshPortalDataJob::computeTimeout`.
    #[must_use]
    pub fn compute_timeout(&self) -> u64 {
        let mut count = self.domains.len() as u64;
        if self.params.is_empty() && self.domains.iter().any(|d| d == "dashboard") {
            count += 1;
        }
        (count * Self::SECONDS_PER_DATASET).clamp(Self::MIN_TIMEOUT, Self::MAX_TIMEOUT)
    }
}

#[job(
    name = "wecic::jobs::RefreshPortalDataJob",
    queue = "default",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl RefreshPortalDataJob {
    fn unique_id(&self) -> String {
        let mut sorted: Vec<&str> = self.domains.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let domains_key = sorted.join(",");
        let params_key = params_hash(&self.params);
        stable_hash(&format!(
            "{}|{domains_key}|{params_key}",
            self.session_token
        ))
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || session.is_offline {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "sync.status",
                json!({
                    "status": "relogin",
                    "domains": self.domains,
                }),
            )
            .await?;
            return Ok(());
        }

        let ordered = self.ordered_domains(&config);
        if ordered.is_empty() {
            return Ok(());
        }

        for domain in &ordered {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "dataset.synced",
                json!({
                    "domain": domain,
                    "force": self.force,
                }),
            )
            .await?;
        }

        record_broadcast(
            &format!("portal-session.{}", self.session_token),
            "sync.status",
            json!({
                "status": "completed",
                "domains": ordered,
            }),
        )
        .await?;

        Ok(())
    }
}
