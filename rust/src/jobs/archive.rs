use std::collections::BTreeMap;

use laravel::config::Section;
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
use crate::portal::{PortalClient, PortalSessionManager};
use crate::snapshots::{BackgroundSync, DatasetRepository, OfflineAccess, PortalDatasetBuilder};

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

    async fn sync(self, config: PortalConfig, client: PortalClient) -> laravel::Result<()> {
        let sessions = PortalSessionManager::new(client.clone());
        let offline = OfflineAccess::new(
            config.clone(),
            sessions.clone(),
            laravel::config().app.key.as_deref(),
        );
        let builder = PortalDatasetBuilder::new(config.clone(), client.clone(), sessions.clone());
        let repository = DatasetRepository::new(config.clone(), builder);
        BackgroundSync::new(config, client, sessions, offline, &repository)
            .sync_account(self.account_id)
            .await?;
        Ok(())
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::snapshots::{DataArchive, DatasetKey};
    use laravel::{Application, config::Env};
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn app() -> Application {
        crate::testing::configure()
            .with_envs([
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", "sqlite::memory:"),
            ])
            .refresh_database()
            .create()
    }

    #[laravel::test(app = app)]
    async fn archive_job_persists_the_refreshed_dataset_after_background_login(
        _app: Application,
    ) -> laravel::Result<()> {
        let server = MockServer::start().await;
        let base = server.uri();
        let mut config = PortalConfig::from_env(&Env::from_iter([
            ("CAMPUS_BASE_URL", base.as_str()),
            ("CAMPUS_REQUEST_DELAY", "0"),
            ("PORTAL_BACKGROUND_SYNC_COURSES_ENABLED", "false"),
            ("PORTAL_OWNER_KEY", "archive-fixture-key"),
        ]));
        config.background_sync.datasets = vec!["profile".into()];
        Mock::given(method("GET"))
            .and(path("/portal/mahasiswa/"))
            .and(query_param_is_missing("mod"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<form method="post" action="?mod=loginact"><input name="txt_username"><input name="txt_password" type="password"></form>"#,
            ))
            .expect(1).mount(&server).await;
        Mock::given(method("POST"))
            .and(query_param("mod", "loginact"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("Dashboard Mahasiswa")
                    .insert_header("set-cookie", "sid=first; Path=/portal/"),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("act", "dashboard"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<title>Dashboard Mahasiswa</title><a href="?mod=logout">Log out</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(query_param("act", "profile"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<div class="card"><table class="table"><tr><td>NIM</td><td>:</td><td>202301001</td></tr><tr><td>Nama</td><td>:</td><td>Refreshed Student</td></tr></table></div>"#,
            ))
            .expect(1).mount(&server).await;
        Mock::given(method("GET"))
            .and(query_param("mod", "logout"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let client = PortalClient::for_mock_server(config.clone());
        let offline = OfflineAccess::new(
            config.clone(),
            PortalSessionManager::new(client.clone()),
            None,
        );
        offline
            .remember("202301001", "test-password", json!({}), Some(true))
            .await?;
        let owner = offline.owner_for_username("202301001");
        let account = offline.find(&owner).await?.unwrap();
        SyncPortalArchiveJob::new(account.id)
            .sync(config.clone(), client)
            .await?;
        let archived = DataArchive::new(config)
            .restore(&owner, &DatasetKey::unparameterized("profile"))
            .await?
            .unwrap();
        assert_eq!(archived.data["personal_data"]["nama"], "Refreshed Student");
        let account = offline.find(&owner).await?.unwrap();
        assert_eq!(
            account.last_background_sync_status.as_deref(),
            Some(PortalOfflineAccount::SYNC_SYNCED)
        );
        assert!(account.last_background_sync_at.is_some());
        Ok(())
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

        let client = PortalClient::new((*config).clone())?;
        self.sync((*config).clone(), client).await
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
