use std::time::Instant;

use laravel::cache;
use laravel::config::Section;
use laravel::crypt::Encrypted;
use laravel::queue::{Queueable, job};
use laravel::time::SignedDuration;
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{
    delete_stored_file, owner_hash_for_username, record_broadcast, store_and_dispatch_notifications,
};
use crate::models::{PortalOfflineAccount, PortalOutboxItem};
use crate::notifications::{NotificationPayload, Urgency};
use crate::portal::{PortalClient, PortalError, PortalSessionManager};

/// Background outbox sender for a single offline account with usable credentials.
///
/// Mirrors `App\Jobs\SendPortalOutboxJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct SendPortalOutboxJob {
    pub account_id: i64,
}

impl SendPortalOutboxJob {
    #[must_use]
    pub const fn new(account_id: i64) -> Self {
        Self { account_id }
    }

    #[must_use]
    pub fn attempt_key(account_id: i64) -> String {
        format!("portal_outbox_send_attempt_{account_id}")
    }
}

#[job(
    name = "wecic::jobs::SendPortalOutboxJob",
    queue = "default",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl SendPortalOutboxJob {
    fn unique_id(&self) -> String {
        self.account_id.to_string()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.outbox.enabled {
            return Ok(());
        }

        let Some(mut account) = PortalOfflineAccount::find(self.account_id).await? else {
            return Ok(());
        };

        let pending_count = PortalOutboxItem::query()
            .filter(PortalOutboxItem::for_owner(&account.owner_hash))
            .filter(PortalOutboxItem::pending())
            .count()
            .await?;
        if pending_count == 0 {
            return Ok(());
        }

        let Some(creds_val) = account.credentials.as_deref() else {
            return Ok(());
        };
        let username = creds_val["username"].as_str().unwrap_or("").to_owned();
        let password = creds_val["password"].as_str().unwrap_or("").to_owned();
        if username.is_empty() || password.is_empty() {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let (token, _) = match manager.create_session(&username, &password, false).await {
            Ok(session) => session,
            Err(PortalError::CredentialsRefused) => {
                account
                    .update()
                    .credentials_rejected_at(laravel::now().timestamp())
                    .credentials(None::<Encrypted<Value>>)
                    .await?;
                return Ok(());
            }
            Err(_) => return Ok(()),
        };

        let flush_result = FlushPortalOutboxJob::new(token.clone(), false)
            .run_for_owner(&account.owner_hash, &config)
            .await;

        let _ = manager.destroy_session(&token).await;
        flush_result
    }
}

/// Flushes queued offline outbox items for an online portal session.
///
/// Mirrors `App\Jobs\FlushPortalOutboxJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct FlushPortalOutboxJob {
    pub session_token: String,
    pub follow_ups: bool,
    pub attempt: u32,
    pub run_id: String,
}

impl FlushPortalOutboxJob {
    pub const MAX_ATTEMPTS: u32 = 5;
    pub const RETRY_DELAY_SECONDS: i64 = 60;
    pub const LOCK_TTL_SECONDS: i64 = 660;

    #[must_use]
    pub fn new(session_token: impl Into<String>, follow_ups: bool) -> Self {
        Self::with_attempt(session_token, follow_ups, 1)
    }

    #[must_use]
    pub fn with_attempt(session_token: impl Into<String>, follow_ups: bool, attempt: u32) -> Self {
        Self {
            session_token: session_token.into(),
            follow_ups,
            attempt: attempt.max(1),
            run_id: hex::encode(rand::random::<[u8; 16]>()),
        }
    }

    #[must_use]
    pub fn lock_key(owner_hash: &str) -> String {
        format!("portal_outbox_flush_{owner_hash}")
    }

    pub(crate) async fn run_for_owner(
        &self,
        owner_hash: &str,
        config: &PortalConfig,
    ) -> laravel::Result<()> {
        let lock_key = Self::lock_key(owner_hash);
        let lock = cache::lock(&lock_key, SignedDuration::from_secs(Self::LOCK_TTL_SECONDS))?;

        if !lock.acquire().await? {
            return Ok(());
        }

        let result = self.flush_locked(owner_hash, config).await;
        let _ = lock.release().await;
        result
    }

    async fn flush_locked(&self, owner_hash: &str, config: &PortalConfig) -> laravel::Result<()> {
        let now = laravel::now().timestamp();

        let abandoned = PortalOutboxItem::query()
            .filter(PortalOutboxItem::for_owner(owner_hash))
            .filter(PortalOutboxItem::status.eq(PortalOutboxItem::STATUS_SENDING))
            .get()
            .await?;

        let mut recovered_notifications = Vec::new();
        for mut item in abandoned {
            let reason = "Pengiriman sebelumnya terhenti sebelum sempat dikonfirmasi.";
            item.update()
                .status(PortalOutboxItem::STATUS_UNVERIFIED)
                .last_error(reason)
                .await?;
            recovered_notifications.push(NotificationPayload {
                kind: "outbox_unverified".to_owned(),
                dataset: Some("outbox".to_owned()),
                record_key: Some(format!("outbox:{}", item.id)),
                dedupe_key: format!("outbox_unverified:{}", item.id),
                title: format!(
                    "Status {} belum dapat dipastikan",
                    item.subject.as_deref().unwrap_or(&item.action)
                ),
                body: Some(reason.to_owned()),
                url: Some("/outbox".to_owned()),
                urgency: Urgency::Critical,
            });
        }
        if !recovered_notifications.is_empty() {
            store_and_dispatch_notifications(owner_hash, &recovered_notifications).await?;
        }

        let queued = PortalOutboxItem::query()
            .filter(PortalOutboxItem::for_owner(owner_hash))
            .filter(PortalOutboxItem::queued())
            .order_by(PortalOutboxItem::id.asc())
            .get()
            .await?;

        let started = Instant::now();
        let budget_secs = config.outbox.flush_start_budget.max(1);
        let mut expired_count = 0usize;
        let mut deferred_count = 0usize;
        let mut notifications = Vec::new();

        for mut item in queued {
            let deadline_passed = item.deadline_at.is_some_and(|deadline| deadline <= now);
            if deadline_passed {
                if let Some(path) = item.file_path.as_deref() {
                    let _ = delete_stored_file(std::path::Path::new(path));
                }
                let reason = "Tenggat waktu sudah lewat sebelum terkirim.";
                item.update()
                    .file_path(None::<String>)
                    .status(PortalOutboxItem::STATUS_EXPIRED)
                    .last_error(reason)
                    .await?;
                expired_count += 1;
                notifications.push(NotificationPayload {
                    kind: "outbox_expired".to_owned(),
                    dataset: Some("outbox".to_owned()),
                    record_key: Some(format!("outbox:{}", item.id)),
                    dedupe_key: format!("outbox_expired:{}", item.id),
                    title: format!(
                        "{} melewati tenggat",
                        item.subject.as_deref().unwrap_or(&item.action)
                    ),
                    body: Some(reason.to_owned()),
                    url: Some("/outbox".to_owned()),
                    urgency: Urgency::Critical,
                });
                continue;
            }

            if item.confirmed_at.is_none() {
                continue;
            }

            if started.elapsed().as_secs() >= budget_secs {
                deferred_count += 1;
                continue;
            }

            let next_attempts = item.attempts + 1;
            item.update().attempts(next_attempts).await?;
            deferred_count += 1;
        }

        if !notifications.is_empty() {
            store_and_dispatch_notifications(owner_hash, &notifications).await?;
        }

        if expired_count > 0 || deferred_count > 0 {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "outbox.flushed",
                json!({
                    "expired": expired_count,
                    "deferred": deferred_count,
                }),
            )
            .await?;
        }

        if self.follow_ups && deferred_count > 0 && self.attempt < Self::MAX_ATTEMPTS {
            Self::with_attempt(
                self.session_token.clone(),
                true,
                self.attempt.saturating_add(1),
            )
            .dispatch()
            .delay(SignedDuration::from_secs(Self::RETRY_DELAY_SECONDS))
            .await?;
        }

        Ok(())
    }
}

#[job(
    name = "wecic::jobs::FlushPortalOutboxJob",
    queue = "default",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl FlushPortalOutboxJob {
    fn unique_id(&self) -> String {
        self.session_token.clone()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.outbox.enabled {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || session.is_offline {
            return Ok(());
        }

        let owner_hash = owner_hash_for_username(&session.username, &config);
        self.run_for_owner(&owner_hash, &config).await
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        let _ = error;
        if self.follow_ups && self.attempt < Self::MAX_ATTEMPTS {
            Self::with_attempt(self.session_token, true, self.attempt.saturating_add(1))
                .dispatch()
                .delay(SignedDuration::from_secs(Self::RETRY_DELAY_SECONDS))
                .await?;
        }
        Ok(())
    }
}
