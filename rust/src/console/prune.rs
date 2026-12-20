use std::path::Path;

use laravel::config::Section;
use laravel::console::{Console, clap, command};
use laravel::crypt::Encrypted;
use laravel::time::{Dates, Timestamp, ToSpan};
use serde_json::Value;

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::delete_stored_file;
use crate::models::{
    PersonalAccessToken, PortalMobileSession, PortalNotification, PortalOfflineAccount,
    PortalOutboxItem, PortalPushToken,
};

/// All five models pruned daily by `model:prune` (mirroring `routes/console.php`).
pub const PRUNABLE_MODELS: &[&str] = &[
    "PortalNotification",
    "PortalOfflineAccount",
    "PortalMobileSession",
    "PortalPushToken",
    "PortalOutboxItem",
];

/// Result counts returned by [`prune_models`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub notifications: usize,
    pub offline_accounts_deleted: usize,
    pub offline_accounts_scrubbed: usize,
    pub mobile_sessions: usize,
    pub push_tokens: usize,
    pub outbox_items: usize,
}

impl PruneReport {
    #[must_use]
    pub const fn total(&self) -> usize {
        self.notifications
            + self.offline_accounts_deleted
            + self.offline_accounts_scrubbed
            + self.mobile_sessions
            + self.push_tokens
            + self.outbox_items
    }
}

/// Custom `model:prune` implementation for Laravel Rust (which lacks PHP's `Prunable` trait).
///
/// Mirrors the exact `prunable()` / `prune()` / `pruning()` semantics of all five
/// prunable PHP models:
/// - `PortalNotification`
/// - `PortalOfflineAccount`
/// - `PortalMobileSession`
/// - `PortalPushToken`
/// - `PortalOutboxItem`
#[derive(Debug, clap::Parser)]
#[command(
    name = "model:prune",
    about = "Prune expired portal records according to configured retention policies"
)]
pub struct ModelPruneCommand {
    /// Model name(s) to prune (defaults to all 5 prunable portal models).
    #[arg(long = "model")]
    pub models: Vec<String>,

    /// Count prunable records without deleting or modifying rows.
    #[arg(long)]
    pub pretend: bool,
}

#[command]
impl ModelPruneCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        let targets: Vec<String> = if self.models.is_empty() {
            PRUNABLE_MODELS.iter().map(|s| (*s).to_owned()).collect()
        } else {
            self.models
        };

        for target in &targets {
            if normalize_model_name(target).is_none() {
                console.error(format!("Unknown prunable model: {target}"));
                return Ok(1);
            }
        }

        let report = prune_models(&config, &targets, self.pretend).await?;
        let verb = if self.pretend {
            "Would prune"
        } else {
            "Pruned"
        };
        console.info(format!(
            "{verb} {} record(s): notifications={}, offline_accounts_deleted={}, offline_accounts_scrubbed={}, mobile_sessions={}, push_tokens={}, outbox_items={}.",
            report.total(),
            report.notifications,
            report.offline_accounts_deleted,
            report.offline_accounts_scrubbed,
            report.mobile_sessions,
            report.push_tokens,
            report.outbox_items,
        ));

        Ok(0)
    }
}

fn normalize_model_name(name: &str) -> Option<&'static str> {
    let base = name.rsplit(['\\', ':']).next().unwrap_or(name).trim();
    match base {
        "PortalNotification" => Some("PortalNotification"),
        "PortalOfflineAccount" => Some("PortalOfflineAccount"),
        "PortalMobileSession" => Some("PortalMobileSession"),
        "PortalPushToken" => Some("PortalPushToken"),
        "PortalOutboxItem" => Some("PortalOutboxItem"),
        _ => None,
    }
}

/// Executes pruning for the requested model names and returns a [`PruneReport`].
pub async fn prune_models(
    config: &PortalConfig,
    models: &[String],
    pretend: bool,
) -> laravel::Result<PruneReport> {
    let mut report = PruneReport::default();

    for raw in models {
        match normalize_model_name(raw) {
            Some("PortalNotification") => {
                report.notifications += prune_notifications(config, pretend).await?;
            }
            Some("PortalOfflineAccount") => {
                let (deleted, scrubbed) = prune_offline_accounts(config, pretend).await?;
                report.offline_accounts_deleted += deleted;
                report.offline_accounts_scrubbed += scrubbed;
            }
            Some("PortalMobileSession") => {
                report.mobile_sessions += prune_mobile_sessions(config, pretend).await?;
            }
            Some("PortalPushToken") => {
                report.push_tokens += prune_push_tokens(config, pretend).await?;
            }
            Some("PortalOutboxItem") => {
                report.outbox_items += prune_outbox_items(config, pretend).await?;
            }
            _ => {}
        }
    }

    Ok(report)
}

async fn prune_notifications(config: &PortalConfig, pretend: bool) -> laravel::Result<usize> {
    let days = i64::from(config.notifications.retention_days.max(1));
    let cutoff = laravel::now().minus(days.days()).timestamp();
    let rows = PortalNotification::query().get().await?;

    let mut count = 0usize;
    for row in rows {
        if row.created_at.is_some_and(|created| created < cutoff) {
            if !pretend {
                row.delete().await?;
            }
            count += 1;
        }
    }
    Ok(count)
}

/// Mirrors `App\Models\PortalOfflineAccount::prunable()` and `prune()`.
async fn prune_offline_accounts(
    config: &PortalConfig,
    pretend: bool,
) -> laravel::Result<(usize, usize)> {
    let credential_days = i64::from(config.background_sync.credential_days.max(1));
    let offline_login_days = i64::from(config.archive.offline_login_days.max(1));
    let retention_days = credential_days.max(offline_login_days);

    let now = laravel::now();
    let cred_cutoff = now.minus(credential_days.days()).timestamp();
    let offline_cutoff = now.minus(offline_login_days.days()).timestamp();
    let retention_cutoff = now.minus(retention_days.days()).timestamp();

    let accounts = PortalOfflineAccount::query().get().await?;
    let mut deleted = 0usize;
    let mut scrubbed = 0usize;

    for mut account in accounts {
        let last_login = account.last_online_login_at;

        if last_login < retention_cutoff {
            if account.background_sync_enabled_at.is_none() {
                if !pretend {
                    account.delete().await?;
                }
                deleted += 1;
                continue;
            }

            let needs_forget = !account.password_hash.is_empty()
                || account.user_info.is_some()
                || account.credentials.is_some()
                || account.credentials_rejected_at.is_some()
                || account.last_offline_login_at.is_some()
                || account.last_background_sync_at.is_some()
                || account.last_background_sync_status.is_some()
                || account.last_background_sync_error.is_some()
                || account.last_course_sync_at.is_some();

            if needs_forget {
                if !pretend {
                    account
                        .update()
                        .password_hash("")
                        .user_info(None::<Encrypted<Value>>)
                        .credentials(None::<Encrypted<Value>>)
                        .credentials_rejected_at(None::<Timestamp>)
                        .last_offline_login_at(None::<Timestamp>)
                        .last_background_sync_at(None::<Timestamp>)
                        .last_background_sync_status(None::<String>)
                        .last_background_sync_error(None::<String>)
                        .last_course_sync_at(None::<Timestamp>)
                        .await?;
                }
                scrubbed += 1;
            }
            continue;
        }

        let clear_creds = account.credentials.is_some()
            && (account.credentials_rejected_at.is_some() || last_login < cred_cutoff);
        let clear_offline = last_login < offline_cutoff
            && (!account.password_hash.is_empty() || account.user_info.is_some());

        if clear_creds || clear_offline {
            if !pretend {
                let mut update = account.update();
                if clear_creds {
                    update = update.credentials(None::<Encrypted<Value>>);
                }
                if clear_offline {
                    update = update.password_hash("").user_info(None::<Encrypted<Value>>);
                }
                update.await?;
            }
            scrubbed += 1;
        }
    }

    Ok((deleted, scrubbed))
}

/// Mirrors `App\Models\PortalMobileSession::prunable()` and `pruning()`.
async fn prune_mobile_sessions(config: &PortalConfig, pretend: bool) -> laravel::Result<usize> {
    let days = i64::from(config.mobile.token_retention_days.max(1));
    let cutoff = laravel::now().minus(days.days()).timestamp();

    let sessions = PortalMobileSession::query().get().await?;
    let mut count = 0usize;

    for session in sessions {
        let tokens = PersonalAccessToken::query()
            .filter(PersonalAccessToken::tokenable_id.eq(session.id))
            .get()
            .await?;

        let has_recent_token = tokens
            .iter()
            .any(|token| token.last_used_at.is_some_and(|used| used >= cutoff));
        if has_recent_token {
            continue;
        }

        if !pretend {
            for token in tokens {
                token.delete().await?;
            }

            let push_tokens = PortalPushToken::query()
                .filter(PortalPushToken::portal_mobile_session_id.eq(session.id))
                .get()
                .await?;
            for mut push in push_tokens {
                push.update().portal_mobile_session_id(None::<i64>).await?;
            }

            session.delete().await?;
        }

        count += 1;
    }

    Ok(count)
}

/// Mirrors `App\Models\PortalPushToken::prunable()`.
async fn prune_push_tokens(config: &PortalConfig, pretend: bool) -> laravel::Result<usize> {
    let days = i64::from(config.mobile.push_token_retention_days.max(1));
    let cutoff = laravel::now().minus(days.days()).timestamp();

    let tokens = PortalPushToken::query().get().await?;
    let mut count = 0usize;

    for token in tokens {
        if token.updated_at.is_some_and(|updated| updated < cutoff) {
            if !pretend {
                token.delete().await?;
            }
            count += 1;
        }
    }

    Ok(count)
}

/// Mirrors `App\Models\PortalOutboxItem::prunable()` and `pruning()`.
async fn prune_outbox_items(config: &PortalConfig, pretend: bool) -> laravel::Result<usize> {
    let days = i64::from(config.outbox.retention_days.max(1));
    let cutoff = laravel::now().minus(days.days()).timestamp();

    let items = PortalOutboxItem::query().get().await?;
    let mut count = 0usize;

    for item in items {
        let is_pending = PortalOutboxItem::PENDING_STATUSES.contains(&item.status.as_str());
        if is_pending {
            continue;
        }
        if item.updated_at.is_some_and(|updated| updated < cutoff) {
            if !pretend {
                if let Some(path) = item.file_path.as_deref() {
                    let _ = delete_stored_file(Path::new(path));
                }
                item.delete().await?;
            }
            count += 1;
        }
    }

    Ok(count)
}
