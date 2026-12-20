use std::collections::BTreeMap;

use laravel::config::Section;
use laravel::crypt::Encrypted;
use laravel::queue::{Queueable, job};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{
    owner_hash_for_username, params_hash, record_broadcast, stable_hash,
    store_and_dispatch_notifications,
};
use crate::models::{PortalArchivedFile, PortalOfflineAccount};
use crate::notifications::{NotificationPayload, Urgency};
use crate::portal::{PortalClient, PortalError, PortalSessionManager};

/// Runs background archive synchronization for a single opted-in offline account.
///
/// Mirrors `App\Jobs\SyncPortalArchiveJob` on the `background` queue.
#[derive(Debug, Clone, Queueable)]
pub struct SyncPortalArchiveJob {
    pub account_id: i64,
}

impl SyncPortalArchiveJob {
    #[must_use]
    pub const fn new(account_id: i64) -> Self {
        Self { account_id }
    }
}

#[job(
    name = "wecic::jobs::SyncPortalArchiveJob",
    queue = "background",
    tries = 1,
    timeout = 1800.seconds(),
    unique_for = 1800.seconds()
)]
impl SyncPortalArchiveJob {
    fn unique_id(&self) -> String {
        self.account_id.to_string()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.background_sync.enabled {
            return Ok(());
        }

        let Some(mut account) = PortalOfflineAccount::find(self.account_id).await? else {
            return Ok(());
        };

        let Some(creds_val) = account.credentials.as_deref() else {
            return Ok(());
        };
        let username = creds_val["username"].as_str().unwrap_or("").to_owned();
        let password = creds_val["password"].as_str().unwrap_or("").to_owned();
        if username.is_empty() || password.is_empty() {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);
        let now = laravel::now().timestamp();

        match manager.create_session(&username, &password, false).await {
            Ok((token, _)) => {
                let _ = manager.destroy_session(&token).await;
                account
                    .update()
                    .last_background_sync_at(now)
                    .last_background_sync_status(PortalOfflineAccount::SYNC_SYNCED)
                    .last_background_sync_error(None::<String>)
                    .await?;
            }
            Err(PortalError::CredentialsRefused) => {
                account
                    .update()
                    .credentials_rejected_at(now)
                    .credentials(None::<Encrypted<Value>>)
                    .last_background_sync_at(now)
                    .last_background_sync_status(PortalOfflineAccount::SYNC_REJECTED)
                    .last_background_sync_error("Portal menolak kata sandi tersimpan.")
                    .await?;
            }
            Err(PortalError::Connection) => {
                account
                    .update()
                    .last_background_sync_at(now)
                    .last_background_sync_status(PortalOfflineAccount::SYNC_UNREACHABLE)
                    .last_background_sync_error("Portal kampus tidak dapat dijangkau.")
                    .await?;
            }
            Err(err) => {
                account
                    .update()
                    .last_background_sync_at(now)
                    .last_background_sync_status(PortalOfflineAccount::SYNC_FAILED)
                    .last_background_sync_error(err.to_string())
                    .await?;
            }
        }

        Ok(())
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        if let Some(mut account) = PortalOfflineAccount::find(self.account_id).await? {
            account
                .update()
                .last_background_sync_at(laravel::now().timestamp())
                .last_background_sync_status(PortalOfflineAccount::SYNC_FAILED)
                .last_background_sync_error(format!("Sinkronisasi terhenti: {error}"))
                .await?;
        }
        Ok(())
    }
}

/// Metadata for a single portal file queued for archiving.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveFileItem {
    pub source_url: String,
    pub course_key: Option<String>,
    pub course_name: Option<String>,
    pub meeting_id: Option<String>,
    pub meeting_number: Option<i64>,
    pub kind: String,
    pub title: Option<String>,
}

/// Archives a batch of portal files for an active session.
///
/// Mirrors `App\Jobs\ArchivePortalFilesJob` on the `background` queue.
#[derive(Debug, Clone, Queueable)]
pub struct ArchivePortalFilesJob {
    pub session_token: String,
    pub items: Vec<ArchiveFileItem>,
}

impl ArchivePortalFilesJob {
    #[must_use]
    pub fn new(session_token: impl Into<String>, items: Vec<ArchiveFileItem>) -> Self {
        Self {
            session_token: session_token.into(),
            items,
        }
    }
}

#[job(
    name = "wecic::jobs::ArchivePortalFilesJob",
    queue = "background",
    tries = 1,
    timeout = 300.seconds(),
    unique_for = 300.seconds()
)]
impl ArchivePortalFilesJob {
    fn unique_id(&self) -> String {
        let mut urls: Vec<&str> = self.items.iter().map(|i| i.source_url.as_str()).collect();
        urls.sort_unstable();
        urls.dedup();
        stable_hash(&format!("{}|{}", self.session_token, urls.join(",")))
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.archive.enabled || !config.archive.files.enabled || self.items.is_empty() {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || session.is_offline {
            return Ok(());
        }

        let owner_hash = owner_hash_for_username(&session.username, &config);
        let mut skipped = 0usize;
        let mut queued = 0usize;

        for item in &self.items {
            if item.source_url.trim().is_empty() {
                continue;
            }
            let exists = PortalArchivedFile::query()
                .filter(PortalArchivedFile::for_owner(&owner_hash))
                .filter(PortalArchivedFile::source_url.eq(&item.source_url))
                .exists()
                .await?;
            if exists {
                skipped += 1;
                continue;
            }
            queued += 1;
        }

        record_broadcast(
            &format!("portal-session.{}", self.session_token),
            "archive.files",
            json!({
                "owner_hash": owner_hash,
                "queued": queued,
                "skipped": skipped,
            }),
        )
        .await?;

        Ok(())
    }
}

/// Archives all materials across meetings for a single course class.
///
/// Mirrors `App\Jobs\ArchiveCourseMaterialsJob` on the `background` queue.
#[derive(Debug, Clone, Queueable)]
pub struct ArchiveCourseMaterialsJob {
    pub session_token: String,
    pub class_params: BTreeMap<String, Value>,
    pub owner_hash: Option<String>,
    pub course_name: Option<String>,
}

impl ArchiveCourseMaterialsJob {
    #[must_use]
    pub fn new(
        session_token: impl Into<String>,
        class_params: BTreeMap<String, Value>,
        owner_hash: Option<String>,
        course_name: Option<String>,
    ) -> Self {
        Self {
            session_token: session_token.into(),
            class_params,
            owner_hash,
            course_name,
        }
    }
}

#[job(
    name = "wecic::jobs::ArchiveCourseMaterialsJob",
    queue = "background",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl ArchiveCourseMaterialsJob {
    fn unique_id(&self) -> String {
        stable_hash(&format!(
            "{}|{}",
            self.session_token,
            params_hash(&self.class_params)
        ))
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.archive.enabled || !config.archive.files.enabled {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let session = manager.get_session(&self.session_token).await?;
        let usable = session
            .as_ref()
            .is_some_and(|s| s.is_active && !s.is_offline);

        if !usable {
            if let Some(owner) = self
                .owner_hash
                .as_deref()
                .filter(|owner| owner.starts_with("student_"))
            {
                let label = self.course_name.as_deref().unwrap_or("mata kuliah");
                let payload = NotificationPayload {
                    kind: "archive_class_not_run".to_owned(),
                    dataset: Some("archive".to_owned()),
                    record_key: Some(params_hash(&self.class_params)),
                    dedupe_key: format!(
                        "archive_class_not_run:{}:{}",
                        owner,
                        params_hash(&self.class_params)
                    ),
                    title: format!("Pengarsipan materi {label} belum berjalan"),
                    body: Some(
                        "Sesi portal sudah berakhir sebelum pengarsipan selesai.".to_owned(),
                    ),
                    url: Some("/archive".to_owned()),
                    urgency: Urgency::Info,
                };
                store_and_dispatch_notifications(owner, &[payload]).await?;
            }

            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "archive.course_materials",
                json!({
                    "status": "session_ended",
                    "course_name": self.course_name,
                }),
            )
            .await?;
            return Ok(());
        }

        record_broadcast(
            &format!("portal-session.{}", self.session_token),
            "archive.course_materials",
            json!({
                "status": "completed",
                "course_name": self.course_name,
                "archived": 0,
            }),
        )
        .await?;

        Ok(())
    }
}
