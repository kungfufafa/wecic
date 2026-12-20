use std::time::Duration;

use laravel::config::Section;
use laravel::config::queue::ConnectionConfig;
use laravel::queue::{Attempt, Queueable, job};
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{owner_hash_for_username, record_broadcast};
use crate::jobs::{FlushPortalOutboxJob, RefreshPortalDataJob, ScanPortalNotificationsJob};
use crate::models::PortalOfflineAccount;
use crate::portal::{KeepAliveOutcome, PortalClient, PortalError, PortalSessionManager};

/// Broadcast message shown when a portal session expires from inactivity.
pub const IDLE_MESSAGE: &str = "Sesi portal telah berakhir karena tidak ada aktivitas.";

/// Broadcast message shown when the campus portal is reachable again for an offline session.
pub const PORTAL_BACK_MESSAGE: &str =
    "Portal kampus sudah dapat diakses kembali. Silakan login ulang untuk melanjutkan.";

/// Broadcast message shown when auto-relogin succeeds during keep-alive.
pub const AUTO_RELOGIN_MESSAGE: &str = "Sesi portal diperbarui otomatis.";

/// Broadcast message shown when manual relogin is required after keep-alive fails.
pub const MANUAL_RELOGIN_MESSAGE: &str =
    "Sesi portal tidak dapat diperbarui otomatis. Silakan login ulang.";

/// Checks whether a portal session has gone idle and expires it when due.
///
/// Mirrors `App\Jobs\ExpirePortalSessionJob` on the `sessions` queue.
#[derive(Debug, Clone, Queueable)]
pub struct ExpirePortalSessionJob {
    pub session_token: String,
    pub offline: bool,
}

impl ExpirePortalSessionJob {
    #[must_use]
    pub fn new(session_token: impl Into<String>, offline: bool) -> Self {
        Self {
            session_token: session_token.into(),
            offline,
        }
    }

    #[must_use]
    pub fn idle_expiry_check_delay(expires_at: Timestamp, now: Timestamp) -> Option<Duration> {
        let remaining = expires_at.duration_since(now).as_secs();
        if remaining > 0 {
            Some(Duration::from_secs(
                u64::try_from(remaining).unwrap_or(60).max(1),
            ))
        } else {
            None
        }
    }
}

#[job(
    name = "wecic::jobs::ExpirePortalSessionJob",
    queue = "sessions",
    backoff = [60.seconds(), 300.seconds()],
    timeout = 60.seconds()
)]
impl ExpirePortalSessionJob {
    async fn handle(self, config: Section<PortalConfig>, attempt: &Attempt) -> laravel::Result<()> {
        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };

        if !session.is_active {
            return Ok(());
        }

        let now = laravel::now().timestamp();
        if let Some(delay) = Self::idle_expiry_check_delay(session.expires_at, now) {
            let secs = i64::try_from(delay.as_secs()).unwrap_or(60);
            attempt.release(SignedDuration::from_secs(secs));
            return Ok(());
        }

        let still_valid = manager.validate_session(&self.session_token).await?;
        if !still_valid && !self.offline {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "session.status",
                json!({
                    "type": "manual_relogin_required",
                    "message": IDLE_MESSAGE,
                }),
            )
            .await?;
        }

        Ok(())
    }
}

/// Keeps a portal session alive upstream and schedules the next refresh.
///
/// Mirrors `App\Jobs\RefreshPortalSessionJob` on the `sessions` queue.
#[derive(Debug, Clone, Queueable)]
pub struct RefreshPortalSessionJob {
    pub session_token: String,
    pub schedule_next: bool,
}

impl RefreshPortalSessionJob {
    #[must_use]
    pub fn new(session_token: impl Into<String>, schedule_next: bool) -> Self {
        Self {
            session_token: session_token.into(),
            schedule_next,
        }
    }

    pub(crate) async fn schedule(
        token: &str,
        manager: &PortalSessionManager,
    ) -> laravel::Result<()> {
        let config = laravel::config();
        if matches!(
            config.queue.connections.get(&config.queue.default),
            Some(ConnectionConfig::Sync | ConnectionConfig::Discard)
        ) {
            return Ok(());
        }
        let seconds = i64::try_from(manager.keep_alive_delay().as_secs()).unwrap_or(60);
        Self::new(token, true)
            .dispatch()
            .delay(SignedDuration::from_secs(seconds))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laravel::{Application, queue::fake};

    fn app() -> Application {
        crate::testing::configure()
            .with_envs([("QUEUE_CONNECTION", "database")])
            .create()
    }

    #[laravel::test(app = app)]
    async fn keep_alive_dispatches_a_delayed_session_job(app: Application) -> laravel::Result<()> {
        let queue = fake();
        let client = PortalClient::new(app.config().section::<PortalConfig>().clone())?;
        let manager = PortalSessionManager::new(client);
        RefreshPortalSessionJob::schedule("fixture-session", &manager).await?;
        queue.assert_pushed_where::<RefreshPortalSessionJob>(|pushed| {
            pushed.queue() == "sessions"
                && pushed.job().session_token == "fixture-session"
                && pushed.job().schedule_next
                && pushed.delay().as_secs() > 0
        });
        Ok(())
    }
}

#[job(
    name = "wecic::jobs::RefreshPortalSessionJob",
    queue = "sessions",
    tries = 3,
    backoff = [60.seconds(), 120.seconds()],
    timeout = 180.seconds(),
    debounce_for = 1800.seconds()
)]
impl RefreshPortalSessionJob {
    fn debounce_id(&self) -> String {
        self.session_token.clone()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let outcome = manager.keep_alive(&self.session_token).await?;
        match outcome {
            KeepAliveOutcome::Alive | KeepAliveOutcome::Relogged => {
                if outcome == KeepAliveOutcome::Relogged {
                    record_broadcast(
                        &format!("portal-session.{}", self.session_token),
                        "session.status",
                        json!({
                            "type": "auto_relogin_succeeded",
                            "message": AUTO_RELOGIN_MESSAGE,
                        }),
                    )
                    .await?;
                }

                if config.sync.keepalive_warmup
                    && !config.sync.warmup_datasets.is_empty()
                    && let Some(session) = manager.get_session(&self.session_token).await?
                {
                    let idle_secs = laravel::now()
                        .timestamp()
                        .duration_since(session.last_activity)
                        .as_secs();
                    let refresh_window =
                        i64::try_from(config.session_refresh_interval).unwrap_or(1200);
                    if idle_secs <= refresh_window {
                        let warmup_delay = i64::try_from(config.sync.warmup_delay).unwrap_or(0);
                        let mut dispatch = RefreshPortalDataJob::new(
                            self.session_token.clone(),
                            config.sync.warmup_datasets.clone(),
                        )
                        .dispatch();
                        if warmup_delay > 0 {
                            dispatch = dispatch.delay(SignedDuration::from_secs(warmup_delay));
                        }
                        dispatch.await?;
                    }
                }

                if self.schedule_next {
                    Self::schedule(&self.session_token, &manager).await?;
                }
            }
            KeepAliveOutcome::Expired => {
                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "session.status",
                    json!({
                        "type": "manual_relogin_required",
                        "message": MANUAL_RELOGIN_MESSAGE,
                    }),
                )
                .await?;
            }
            KeepAliveOutcome::Idle => {
                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "session.status",
                    json!({
                        "type": "manual_relogin_required",
                        "message": IDLE_MESSAGE,
                    }),
                )
                .await?;
            }
            KeepAliveOutcome::Inactive | KeepAliveOutcome::Missing | KeepAliveOutcome::Offline => {}
        }

        Ok(())
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        let _ = (&self.session_token, error);
        Ok(())
    }
}

/// Periodically retries resuming an offline portal session once the campus portal
/// becomes reachable again.
///
/// Mirrors `App\Jobs\ResumeOfflineSessionJob` on the `sessions` queue.
#[derive(Debug, Clone, Queueable)]
pub struct ResumeOfflineSessionJob {
    pub session_token: String,
    pub attempt: u32,
}

impl ResumeOfflineSessionJob {
    #[must_use]
    pub fn new(session_token: impl Into<String>, attempt: u32) -> Self {
        Self {
            session_token: session_token.into(),
            attempt: attempt.max(1),
        }
    }

    #[must_use]
    pub fn next_delay(config: &PortalConfig, attempt: u32) -> Duration {
        let base = config.archive.offline_resume_interval.max(30);
        let max = config.archive.offline_resume_max_interval.max(base);
        let shift = attempt.saturating_sub(1).min(10);
        let delay = base.saturating_mul(1u64 << shift).min(max);
        Duration::from_secs(delay)
    }
}

#[job(
    name = "wecic::jobs::ResumeOfflineSessionJob",
    queue = "sessions",
    tries = 1,
    timeout = 180.seconds(),
    unique_for = 1500.seconds()
)]
impl ResumeOfflineSessionJob {
    fn unique_id(&self) -> String {
        self.session_token.clone()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.archive.offline_resume {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client.clone());

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || !session.is_offline {
            return Ok(());
        }

        let owner_hash = owner_hash_for_username(&session.username, &config);
        let account = PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::owner_hash.eq(&owner_hash))
            .first()
            .await?;

        let Some(mut account) = account else {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "session.status",
                json!({
                    "type": "offline_session_unresumable",
                    "message": PORTAL_BACK_MESSAGE,
                }),
            )
            .await?;
            return Ok(());
        };

        let Some(creds_val) = account.credentials.as_deref() else {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "session.status",
                json!({
                    "type": "offline_session_unresumable",
                    "message": PORTAL_BACK_MESSAGE,
                }),
            )
            .await?;
            return Ok(());
        };

        let username = creds_val["username"]
            .as_str()
            .unwrap_or(&session.username)
            .to_owned();
        let password = creds_val["password"].as_str().unwrap_or("").to_owned();

        if password.is_empty() {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "session.status",
                json!({
                    "type": "offline_session_unresumable",
                    "message": PORTAL_BACK_MESSAGE,
                }),
            )
            .await?;
            return Ok(());
        }

        match client.login(&username, &password).await {
            Ok(_login) => {
                account
                    .update()
                    .last_online_login_at(laravel::now().timestamp())
                    .credentials_rejected_at(None::<Timestamp>)
                    .await?;

                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "session.status",
                    json!({
                        "type": "offline_session_resumed",
                        "message": "Koneksi portal pulih dan sesi dilanjutkan.",
                    }),
                )
                .await?;

                FlushPortalOutboxJob::new(self.session_token.clone(), true)
                    .dispatch()
                    .await?;

                if !config.sync.warmup_datasets.is_empty() {
                    RefreshPortalDataJob::new(
                        self.session_token.clone(),
                        config.sync.warmup_datasets.clone(),
                    )
                    .dispatch()
                    .await?;
                }

                ScanPortalNotificationsJob::new(self.session_token, false)
                    .dispatch()
                    .await?;
            }
            Err(PortalError::Connection) => {
                let delay = Self::next_delay(&config, self.attempt);
                let secs = i64::try_from(delay.as_secs()).unwrap_or(60);
                Self::new(self.session_token, self.attempt.saturating_add(1))
                    .dispatch()
                    .delay(SignedDuration::from_secs(secs))
                    .await?;
            }
            Err(PortalError::CredentialsRefused) => {
                account
                    .update()
                    .credentials_rejected_at(laravel::now().timestamp())
                    .credentials(None::<laravel::crypt::Encrypted<Value>>)
                    .await?;

                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "session.status",
                    json!({
                        "type": "offline_session_rejected",
                        "message": "Kata sandi portal ditolak. Silakan login ulang.",
                    }),
                )
                .await?;
            }
            Err(_) => {
                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "session.status",
                    json!({
                        "type": "offline_session_unresumable",
                        "message": PORTAL_BACK_MESSAGE,
                    }),
                )
                .await?;
            }
        }

        Ok(())
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        let _ = error;
        Self::new(self.session_token, self.attempt.saturating_add(1))
            .dispatch()
            .delay(60.seconds())
            .await?;
        Ok(())
    }
}
