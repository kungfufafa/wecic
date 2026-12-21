use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use laravel::config::Section;
use laravel::console::{Console, clap, command};

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{
    OperationState, delete_stored_file, get_operation_state, portal_uploads_dir,
    record_operation_state, release_target_lock,
};

/// Settles abandoned temporary portal upload files and releases any stale target locks
/// (`portal:recover-uploads`).
///
/// Mirrors `App\Console\Commands\RecoverPortalUploadsCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:recover-uploads",
    about = "Recover abandoned portal upload operations and remove stale temporary files"
)]
pub struct RecoverPortalUploadsCommand;

impl RecoverPortalUploadsCommand {
    /// Computes the age threshold in seconds after which a temporary upload file is
    /// considered abandoned.
    #[must_use]
    pub fn abandoned_after_seconds(config: &PortalConfig) -> u64 {
        config
            .actions
            .upload_time_limit
            .max(config.actions.upload_request_timeout)
            .max(60)
            + 120
    }
}

#[command]
impl RecoverPortalUploadsCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        let dir = portal_uploads_dir();
        if !dir.exists() {
            console.info("No temporary upload directory found; nothing to recover.");
            return Ok(0);
        }

        let abandoned_after = Self::abandoned_after_seconds(&config);
        let now = SystemTime::now();

        let mut settled = 0usize;
        let mut deleted = 0usize;
        let mut failed = 0usize;

        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) => {
                console.error(format!(
                    "Could not read upload directory {}: {err}",
                    dir.display()
                ));
                return Ok(1);
            }
        };

        for entry in entries {
            let Ok(entry) = entry else {
                failed += 1;
                continue;
            };
            let path = entry.path();
            if !path.is_file() {
                continue;
            }

            let age_secs = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|modified| now.duration_since(modified).ok())
                .map_or(0, |dur| dur.as_secs());

            if age_secs < abandoned_after {
                continue;
            }

            if let Some(op_id) = operation_id_from_path(&path)
                && let Some(state) = get_operation_state(&op_id).await?
                && !state.is_final()
            {
                let message = match state.kind.as_str() {
                    "exam_upload" => {
                        "Proses unggah jawaban ujian terhenti sebelum sempat dikonfirmasi. Periksa status ujian di portal sebelum mengunggah ulang."
                    }
                    _ => {
                        "Proses unggah tugas terhenti sebelum sempat dikonfirmasi. Periksa status tugas di portal sebelum mengunggah ulang."
                    }
                };

                let lock_key = state
                    .extra
                    .get("target_lock_key")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let lock_owner = state
                    .extra
                    .get("target_lock_owner")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);

                record_operation_state(
                    &config,
                    &op_id,
                    &state.owner_hash,
                    &state.kind,
                    OperationState::STATUS_UNVERIFIED,
                    "abandoned",
                    message,
                    BTreeMap::new(),
                )
                .await?;

                release_target_lock(lock_key.as_deref(), lock_owner.as_deref()).await;
                settled += 1;
            }

            match delete_stored_file(&path) {
                Ok(true) => deleted += 1,
                Ok(false) => {}
                Err(err) => {
                    console.warn(format!("Could not delete {}: {err}", path.display()));
                    failed += 1;
                }
            }
        }

        console.info(format!(
            "Recovered uploads: settled={settled}, deleted={deleted}, failed={failed}."
        ));
        Ok(if failed > 0 { 1 } else { 0 })
    }
}

fn operation_id_from_path(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?.trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_owned())
    }
}
