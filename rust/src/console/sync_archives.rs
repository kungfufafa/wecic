use laravel::config::Section;
use laravel::console::{Console, clap, command};
use laravel::time::SignedDuration;

use crate::config::portal::PortalConfig;
use crate::jobs::SyncPortalArchiveJob;
use crate::models::PortalOfflineAccount;

/// Dispatches background archive sync jobs for due opted-in offline accounts
/// (`portal:sync-archives`).
///
/// Mirrors `App\Console\Commands\SyncPortalArchivesCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:sync-archives",
    about = "Dispatch background portal archive sync jobs for due accounts"
)]
pub struct SyncPortalArchivesCommand {
    /// Maximum number of accounts to dispatch in this run.
    #[arg(long)]
    pub limit: Option<usize>,
}

#[command]
impl SyncPortalArchivesCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        if !config.background_sync.enabled {
            console.info("Background archive sync is disabled.");
            return Ok(0);
        }

        let limit = self
            .limit
            .unwrap_or(config.background_sync.batch_size)
            .max(1);
        let credential_days = i64::from(config.background_sync.credential_days.max(1));
        let interval_minutes = i64::try_from(config.background_sync.interval.max(1)).unwrap_or(180);
        let interval_secs = interval_minutes.saturating_mul(60);
        let due_before = laravel::now().timestamp() - SignedDuration::from_secs(interval_secs);

        let accounts = PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::with_usable_credentials(
                credential_days,
            ))
            .order_by(PortalOfflineAccount::last_background_sync_at.asc())
            .get()
            .await?;

        let mut dispatched = 0usize;
        for account in accounts {
            if dispatched >= limit {
                break;
            }
            let is_due = account
                .last_background_sync_at
                .is_none_or(|synced| synced <= due_before);
            if !is_due {
                continue;
            }

            SyncPortalArchiveJob::new(account.id).dispatch().await?;
            dispatched += 1;
        }

        console.info(format!(
            "Dispatched background archive sync for {dispatched} account(s)."
        ));
        Ok(0)
    }
}
