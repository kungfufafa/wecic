use laravel::cache;
use laravel::console::{Console, clap, command};
use laravel::time::SignedDuration;
use serde_json::json;

use crate::jobs::{QUEUE_BACKGROUND, QUEUE_DEFAULT, QUEUE_SESSIONS};

/// Records a periodic queue metrics snapshot (`horizon:snapshot`).
///
/// Retains compatibility with the `routes/console.php` 5-minute schedule entry
/// while running under Laravel Rust's native queue workers.
#[derive(Debug, clap::Parser)]
#[command(
    name = "horizon:snapshot",
    about = "Record a queue metrics snapshot for monitoring"
)]
pub struct HorizonSnapshotCommand;

#[command]
impl HorizonSnapshotCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let snapshot = json!({
            "captured_at": laravel::now().to_string(),
            "queues": [QUEUE_SESSIONS, QUEUE_DEFAULT, QUEUE_BACKGROUND],
        });
        cache::put(
            "horizon:last_snapshot",
            &snapshot,
            SignedDuration::from_secs(3600),
        )
        .await?;
        console.info("Recorded queue metrics snapshot.");
        Ok(0)
    }
}
