use laravel::schedule::{Schedule, tasks};
use laravel::time::SignedDuration;

use crate::notifications::schedule_away_reminders;

/// Registers all 6 scheduled tasks matching `routes/console.php`:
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
