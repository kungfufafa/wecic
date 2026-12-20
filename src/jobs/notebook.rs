use std::time::Duration;

use laravel::cache;
use laravel::config::Section;
use laravel::queue::{MiddlewareGroup, Queueable, job};
use laravel::time::Timestamp;
use serde_json::json;

use crate::config::notebook::NotebookConfig;
use crate::config::portal::PortalConfig;
use crate::config::services::ServicesConfig;
use crate::jobs::middleware::{UseNotebookOwnerAiSettings, WithoutOverlapping};
use crate::jobs::runtime::record_broadcast;
use crate::models::{Notebook, NotebookSource};
use crate::portal::{PortalClient, PortalSessionManager};

/// Ingests a single [`NotebookSource`] (extracting text, chunking, and summarizing).
///
/// Mirrors `App\Jobs\IngestNotebookSourceJob` on the `default` queue with:
/// - `tries = 1`, `timeout = 300s`, `unique_for = 3600s`
/// - `WithoutOverlapping` (360s) + `UseNotebookOwnerAiSettings` middleware.
#[derive(Debug, Clone, Queueable)]
pub struct IngestNotebookSourceJob {
    pub source_id: i64,
}

impl IngestNotebookSourceJob {
    pub const UNIQUE_LOCK_SECONDS: i64 = 3600;
    pub const OVERLAP_LOCK_SECONDS: u64 = 360;

    #[must_use]
    pub const fn new(source_id: i64) -> Self {
        Self { source_id }
    }

    /// Releases the unique/overlap cache lock for a source so a retry can be dispatched.
    pub async fn release_unique_lock(source_id: i64) -> laravel::Result<()> {
        let overlap_key = WithoutOverlapping::new(
            format!("notebook-source-{source_id}"),
            Duration::from_secs(1),
        )
        .lock_key();
        if let Ok(lock) = cache::lock(&overlap_key, laravel::time::SignedDuration::from_secs(1)) {
            let _ = lock.force_release().await;
        }
        Ok(())
    }

    async fn queue_next_requested_readings(
        notebook_id: i64,
        config: &NotebookConfig,
    ) -> laravel::Result<()> {
        let max_per_notebook = config.limits.queued_readings.max(1);
        let next_sources = NotebookSource::query()
            .filter(NotebookSource::notebook_id.eq(notebook_id))
            .filter(NotebookSource::status.eq(NotebookSource::STATUS_PENDING))
            .filter(NotebookSource::requested_at.is_not_null())
            .filter(NotebookSource::queued_at.is_null())
            .order_by(NotebookSource::requested_at.asc())
            .limit(max_per_notebook as u64)
            .get()
            .await?;

        for mut source in next_sources {
            source
                .update()
                .queued_at(laravel::now().timestamp())
                .await?;
            Self::new(source.id).dispatch().await?;
        }

        Ok(())
    }
}

#[job(
    name = "wecic::jobs::IngestNotebookSourceJob",
    queue = "default",
    tries = 1,
    timeout = 300.seconds(),
    unique_for = 3600.seconds()
)]
impl IngestNotebookSourceJob {
    fn unique_id(&self) -> String {
        self.source_id.to_string()
    }

    fn middleware(&self) -> MiddlewareGroup {
        MiddlewareGroup::new()
            .with(
                WithoutOverlapping::new(
                    format!("notebook-source-{}", self.source_id),
                    Duration::from_secs(Self::OVERLAP_LOCK_SECONDS),
                )
                .dont_release(),
            )
            .with(UseNotebookOwnerAiSettings::for_source(self.source_id))
    }

    async fn handle(
        self,
        config: Section<NotebookConfig>,
        services: Section<ServicesConfig>,
    ) -> laravel::Result<()> {
        let Some(mut source) = NotebookSource::find(self.source_id).await? else {
            return Ok(());
        };
        let notebook_id = source.notebook_id;

        if source.status == NotebookSource::STATUS_READY {
            Self::queue_next_requested_readings(notebook_id, &config).await?;
            return Ok(());
        }

        source
            .update()
            .status(NotebookSource::STATUS_PROCESSING)
            .error(None::<String>)
            .await?;

        if let Some(path) = source.disk_path.clone().filter(|p| !p.trim().is_empty()) {
            let file_path = std::path::Path::new(&path);
            if file_path.exists() {
                let bytes = std::fs::read(file_path)?;
                let mime = source.mime.as_deref().unwrap_or("text/plain");
                let providers = crate::notebook::ai::AiProviders::new(&config, &services)
                    .map_err(|err| std::io::Error::other(err.to_string()))?;
                let reader = crate::notebook::documents::SourceReader::new(&config, &providers);
                match reader.read(&bytes, mime, &source.title).await {
                    Ok(doc) => {
                        let chars: usize = doc.pages.iter().map(|p| p.text.chars().count()).sum();
                        let char_count = i64::try_from(chars).unwrap_or(0);
                        let page_count = i64::try_from(doc.pages.len()).ok();
                        source
                            .update()
                            .char_count(char_count)
                            .page_count(page_count)
                            .truncated(doc.truncated)
                            .status(NotebookSource::STATUS_READY)
                            .queued_at(None::<Timestamp>)
                            .await?;
                    }
                    Err(err) => {
                        source
                            .update()
                            .status(NotebookSource::STATUS_FAILED)
                            .error(err.to_string())
                            .queued_at(None::<Timestamp>)
                            .await?;
                    }
                }
            } else {
                source
                    .update()
                    .status(NotebookSource::STATUS_FAILED)
                    .error("Berkas sumber tidak ditemukan di penyimpanan.")
                    .queued_at(None::<Timestamp>)
                    .await?;
            }
        } else {
            source
                .update()
                .status(NotebookSource::STATUS_READY)
                .queued_at(None::<Timestamp>)
                .await?;
        }

        Self::queue_next_requested_readings(notebook_id, &config).await?;
        Ok(())
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        if let Some(mut source) = NotebookSource::find(self.source_id).await? {
            source
                .update()
                .status(NotebookSource::STATUS_FAILED)
                .error(format!("Gagal memproses sumber catatan: {error}"))
                .queued_at(None::<Timestamp>)
                .await?;
        }
        Ok(())
    }
}

/// Synchronizes a course notebook with the portal's class meetings and archived files.
///
/// Mirrors `App\Jobs\SyncCourseNotebookJob` on the `background` queue with
/// `UseNotebookOwnerAiSettings` middleware.
#[derive(Debug, Clone, Queueable)]
pub struct SyncCourseNotebookJob {
    pub notebook_id: i64,
    pub session_token: String,
}

impl SyncCourseNotebookJob {
    #[must_use]
    pub fn new(notebook_id: i64, session_token: impl Into<String>) -> Self {
        Self {
            notebook_id,
            session_token: session_token.into(),
        }
    }
}

#[job(
    name = "wecic::jobs::SyncCourseNotebookJob",
    queue = "background",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl SyncCourseNotebookJob {
    fn unique_id(&self) -> String {
        self.notebook_id.to_string()
    }

    fn middleware(&self) -> MiddlewareGroup {
        MiddlewareGroup::new().with(UseNotebookOwnerAiSettings::for_notebook(self.notebook_id))
    }

    async fn handle(
        self,
        portal_config: Section<PortalConfig>,
        notebook_config: Section<NotebookConfig>,
    ) -> laravel::Result<()> {
        let Some(notebook) = Notebook::find(self.notebook_id).await? else {
            return Ok(());
        };
        if notebook.kind != Notebook::KIND_COURSE {
            return Ok(());
        }
        let has_class_id = notebook
            .class_params
            .as_ref()
            .and_then(|params| params.get("id"))
            .is_some();
        if !has_class_id {
            return Ok(());
        }

        let client = PortalClient::new((*portal_config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || session.is_offline {
            return Ok(());
        }

        IngestNotebookSourceJob::queue_next_requested_readings(notebook.id, &notebook_config)
            .await?;

        record_broadcast(
            &format!("portal-session.{}", self.session_token),
            "notebook.synced",
            json!({
                "notebook_id": notebook.id,
                "course_key": notebook.course_key,
            }),
        )
        .await?;

        Ok(())
    }
}
