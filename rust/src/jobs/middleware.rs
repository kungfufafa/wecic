use std::sync::Arc;
use std::time::Duration;

use laravel::cache;
use laravel::queue::{Attempt, Middleware, Next};
use laravel::time::SignedDuration;

use crate::models::{Notebook, NotebookAiSetting, NotebookSource};

tokio::task_local! {
    static ACTIVE_AI_SETTING: Option<Arc<NotebookAiSetting>>;
}

/// Returns the active notebook owner's [`NotebookAiSetting`] when running inside
/// [`UseNotebookOwnerAiSettings`].
#[must_use]
pub fn current_notebook_ai_setting() -> Option<Arc<NotebookAiSetting>> {
    ACTIVE_AI_SETTING.try_with(Clone::clone).ok().flatten()
}

/// Target used by [`UseNotebookOwnerAiSettings`] to resolve the notebook owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotebookAiOwnerTarget {
    Notebook(i64),
    Source(i64),
}

/// Job middleware mirroring PHP `App\Jobs\Middleware\UseNotebookOwnerAiSettings`.
///
/// Resolves the notebook owner's [`NotebookAiSetting`] and scopes it to the current
/// async task while the job runs. Always clears the scope when `next.run()` completes
/// or fails.
#[derive(Debug, Clone, Copy)]
pub struct UseNotebookOwnerAiSettings {
    target: NotebookAiOwnerTarget,
}

impl UseNotebookOwnerAiSettings {
    #[must_use]
    pub const fn for_notebook(notebook_id: i64) -> Self {
        Self {
            target: NotebookAiOwnerTarget::Notebook(notebook_id),
        }
    }

    #[must_use]
    pub const fn for_source(source_id: i64) -> Self {
        Self {
            target: NotebookAiOwnerTarget::Source(source_id),
        }
    }

    async fn resolve_owner_hash(self) -> laravel::Result<Option<String>> {
        let notebook_id = match self.target {
            NotebookAiOwnerTarget::Notebook(id) => id,
            NotebookAiOwnerTarget::Source(source_id) => {
                let Some(source) = NotebookSource::find(source_id).await? else {
                    return Ok(None);
                };
                source.notebook_id
            }
        };

        let Some(notebook) = Notebook::find(notebook_id).await? else {
            return Ok(None);
        };

        Ok(Some(notebook.owner_hash))
    }
}

impl Middleware for UseNotebookOwnerAiSettings {
    async fn handle(self, _attempt: &Attempt, next: Next) -> laravel::Result<()> {
        let owner_hash = self.resolve_owner_hash().await?;
        let setting = match owner_hash {
            Some(owner) => NotebookAiSetting::query()
                .filter(NotebookAiSetting::for_owner(&owner))
                .first()
                .await?
                .map(Arc::new),
            None => None,
        };

        ACTIVE_AI_SETTING.scope(setting, next.run()).await
    }
}

/// Cache-lock overlap guard middleware mirroring Laravel's `WithoutOverlapping`.
///
/// Acquires a cache lock for `key` with `expire_after`. If the lock is already held,
/// either releases the job with `release_after` (when set) or skips execution without
/// failing.
#[derive(Debug, Clone)]
pub struct WithoutOverlapping {
    key: String,
    expire_after: Duration,
    release_after: Option<Duration>,
}

impl WithoutOverlapping {
    #[must_use]
    pub fn new(key: impl Into<String>, expire_after: Duration) -> Self {
        Self {
            key: key.into(),
            expire_after,
            release_after: None,
        }
    }

    #[must_use]
    pub const fn release_after(mut self, delay: Duration) -> Self {
        self.release_after = Some(delay);
        self
    }

    #[must_use]
    pub fn dont_release(mut self) -> Self {
        self.release_after = None;
        self
    }

    #[must_use]
    pub fn lock_key(&self) -> String {
        format!("job_without_overlapping:{}", self.key)
    }
}

impl Middleware for WithoutOverlapping {
    async fn handle(self, attempt: &Attempt, next: Next) -> laravel::Result<()> {
        let ttl =
            SignedDuration::from_secs(i64::try_from(self.expire_after.as_secs()).unwrap_or(360));
        let lock = cache::lock(&self.lock_key(), ttl)?;
        if !lock.acquire().await? {
            if let Some(delay) = self.release_after {
                let seconds = i64::try_from(delay.as_secs()).unwrap_or(30);
                attempt.release(SignedDuration::from_secs(seconds));
            }
            return Ok(());
        }

        let result = next.run().await;
        let _ = lock.release().await;
        result
    }
}
