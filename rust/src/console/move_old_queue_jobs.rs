use laravel::console::{Console, clap, command};
use laravel::db;

use crate::jobs::{QUEUE_BACKGROUND, QUEUE_DEFAULT, QUEUE_SESSIONS};

/// Maps legacy PHP database queue names to the three current queue names.
#[must_use]
pub fn map_legacy_queue_name(queue: &str) -> &'static str {
    match queue {
        "campus-sessions" => QUEUE_SESSIONS,
        "campus-background" => QUEUE_BACKGROUND,
        "campus-uploads" | "campus-refresh" | "campus-notifications" => QUEUE_DEFAULT,
        _ => QUEUE_DEFAULT,
    }
}

/// Migrates leftover jobs and failed jobs from legacy database queue names to
/// the current `sessions`, `default`, and `background` queues (`portal:move-old-queue-jobs`).
///
/// Mirrors `App\Console\Commands\MoveOldQueueJobsCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:move-old-queue-jobs",
    about = "Move waiting/orphaned jobs from legacy database queues to current queues"
)]
pub struct MoveOldQueueJobsCommand;

#[command]
impl MoveOldQueueJobsCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let now_secs = laravel::now().timestamp().as_second();
        let orphaned_before = now_secs - 1800;

        let waiting = db::query!(
            "SELECT id, queue FROM jobs WHERE reserved_at IS NULL OR reserved_at <= {orphaned_before}"
        )
        .select()
        .await
        .unwrap_or_default();

        let mut moved = 0usize;
        for row in waiting {
            let Ok(row_id) = row.try_get::<i64>("id") else {
                continue;
            };
            let Ok(queue) = row.try_get::<String>("queue") else {
                continue;
            };
            let target_queue = map_legacy_queue_name(&queue);
            if target_queue != queue {
                db::query!(
                    "UPDATE jobs SET queue = {target_queue}, reserved_at = NULL WHERE id = {row_id}"
                )
                .update()
                .await?;
                moved += 1;
            }
        }

        let updated_failed = db::query!(
            "UPDATE failed_jobs SET connection = 'redis', queue = CASE queue \
             WHEN 'campus-sessions' THEN 'sessions' \
             WHEN 'campus-background' THEN 'background' \
             WHEN 'campus-uploads' THEN 'default' \
             WHEN 'campus-refresh' THEN 'default' \
             WHEN 'campus-notifications' THEN 'default' \
             ELSE queue END \
             WHERE connection = 'database'"
        )
        .update()
        .await
        .unwrap_or(0);

        console.info(format!(
            "Moved {moved} queued job(s) and updated {updated_failed} failed job record(s)."
        ));
        Ok(0)
    }
}
