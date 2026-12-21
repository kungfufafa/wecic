//! Application console commands and scheduled tasks.

pub mod capture_fixtures;
pub mod endpoints;
pub mod horizon;
pub mod prune;
pub mod recover_uploads;
pub mod rekey_announcements;
pub mod remind_away;
pub mod send_outbox;
pub mod sync_archives;

use laravel::schedule::{Schedule, tasks};
use laravel::time::SignedDuration;

use crate::notifications::schedule_away_reminders;

pub use capture_fixtures::{CapturePortalFixturesCommand, MeetingSpec};
pub use endpoints::PortalEndpointsCommand;
pub use horizon::HorizonSnapshotCommand;
pub use prune::{ModelPruneCommand, PRUNABLE_MODELS, PruneReport, prune_models};
pub use recover_uploads::RecoverPortalUploadsCommand;
pub use rekey_announcements::RekeyAnnouncementNotificationsCommand;
pub use remind_away::RemindAwayStudentsCommand;
pub use send_outbox::SendPortalOutboxCommand;
pub use sync_archives::SyncPortalArchivesCommand;

/// Registers application commands on the Laravel Rust CLI.
pub fn register_commands(commands: &mut laravel::console::Commands) {
    commands
        .add::<CapturePortalFixturesCommand>()
        .add::<HorizonSnapshotCommand>()
        .add::<ModelPruneCommand>()
        .add::<PortalEndpointsCommand>()
        .add::<RecoverPortalUploadsCommand>()
        .add::<RekeyAnnouncementNotificationsCommand>()
        .add::<RemindAwayStudentsCommand>()
        .add::<SendPortalOutboxCommand>()
        .add::<SyncPortalArchivesCommand>();
}

/// Registers all 6 scheduled tasks:
/// 1. `horizon:snapshot` — every 5 minutes
/// 2. `model:prune` (all 5 portal models) — daily
/// 3. `portal:recover-uploads` — every 5 minutes
/// 4. `portal:send-outbox` — every 5 minutes, without overlapping (5 min)
/// 5. `portal:remind-away` — every 10 minutes, without overlapping (5 min)
/// 6. `portal:sync-archives` — every 15 minutes, without overlapping (10 min)
#[tasks]
pub fn register_schedules(schedule: &mut Schedule) {
    schedule.command("horizon:snapshot").every_five_minutes();

    schedule
        .command(
            "model:prune --model PortalNotification --model PortalOfflineAccount --model PortalMobileSession --model PortalPushToken --model PortalOutboxItem",
        )
        .daily();

    schedule
        .command("portal:recover-uploads")
        .every_five_minutes();

    schedule
        .command("portal:send-outbox")
        .every_five_minutes()
        .without_overlapping_for(SignedDuration::from_secs(5 * 60));

    schedule_away_reminders(schedule);

    schedule
        .command("portal:sync-archives")
        .every_fifteen_minutes()
        .without_overlapping_for(SignedDuration::from_secs(10 * 60));
}
