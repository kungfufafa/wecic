use std::collections::BTreeSet;

use laravel::config::Section;
use laravel::console::{Console, clap, command};

use crate::config::portal::PortalConfig;
use crate::jobs::SendAwayRemindersJob;
use crate::models::PortalPushToken;

/// Dispatches away reminder jobs for every student with registered push devices
/// (`portal:remind-away`).
///
/// Mirrors `App\Console\Commands\RemindAwayStudentsCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:remind-away",
    about = "Dispatch away deadline and attendance reminders for push-enabled students"
)]
pub struct RemindAwayStudentsCommand;

#[command]
impl RemindAwayStudentsCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        if !config.mobile.away_reminders {
            console.info("Away reminders are disabled.");
            return Ok(0);
        }

        let tokens = PortalPushToken::query().get().await?;
        let owners: BTreeSet<String> = tokens.into_iter().map(|row| row.owner_hash).collect();

        for owner_hash in &owners {
            SendAwayRemindersJob::new(owner_hash.clone())
                .dispatch()
                .await?;
        }

        console.info(format!(
            "Dispatched away reminder jobs for {} student(s).",
            owners.len()
        ));
        Ok(0)
    }
}
