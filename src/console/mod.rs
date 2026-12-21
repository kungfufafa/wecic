//! Application console commands and scheduled tasks.

pub mod capture_fixtures;
pub mod endpoints;
pub mod horizon;
pub mod prune;
pub mod recover_uploads;
pub mod rekey_announcements;
pub mod remind_away;
pub mod schedule;
pub mod send_outbox;
pub mod sync_archives;

pub use capture_fixtures::{CapturePortalFixturesCommand, MeetingSpec};
pub use endpoints::PortalEndpointsCommand;
pub use horizon::HorizonSnapshotCommand;
pub use prune::{ModelPruneCommand, PRUNABLE_MODELS, PruneReport, prune_models};
pub use recover_uploads::RecoverPortalUploadsCommand;
pub use rekey_announcements::RekeyAnnouncementNotificationsCommand;
pub use remind_away::RemindAwayStudentsCommand;
pub use schedule::register_schedules;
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
