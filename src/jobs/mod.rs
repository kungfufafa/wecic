//! Queue jobs and job middleware ported from `app/Jobs/`.
//!
//! Three queues mirror `config/horizon.php`:
//! - [`QUEUE_SESSIONS`] (`sessions`, timeout 300s): session keep-alive, idle expiry, offline resume
//! - [`QUEUE_DEFAULT`] (`default`, timeout 600s): refresh, notifications, push, outbox, uploads, notebook ingest
//! - [`QUEUE_BACKGROUND`] (`background`, timeout 1800s): archive sync, file/course archiving, course notebook sync

pub mod archive;
pub mod middleware;
pub mod notebook;
pub mod notifications;
pub mod outbox;
pub mod refresh;
pub mod runtime;
pub mod sessions;
pub mod uploads;

/// Queue name for portal session lifecycle jobs (Horizon timeout: 300s).
pub const QUEUE_SESSIONS: &str = "sessions";

/// Default queue name for interactive background work (Horizon timeout: 600s).
pub const QUEUE_DEFAULT: &str = "default";

/// Queue name for long-running background archiving and course sync (Horizon timeout: 1800s).
pub const QUEUE_BACKGROUND: &str = "background";

pub use archive::{
    ArchiveCourseMaterialsJob, ArchiveFileItem, ArchivePortalFilesJob, SyncPortalArchiveJob,
};
pub use middleware::{
    NotebookAiOwnerTarget, UseNotebookOwnerAiSettings, WithoutOverlapping,
    current_notebook_ai_setting,
};
pub use notebook::{IngestNotebookSourceJob, SyncCourseNotebookJob};
pub use notifications::{
    ScanPortalNotificationsJob, SendAwayRemindersJob, SendPortalPushNotificationsJob,
};
pub use outbox::{FlushPortalOutboxJob, SendPortalOutboxJob};
pub use refresh::RefreshPortalDataJob;
pub use runtime::{
    OperationState, RecordedBroadcast, dispatch_after_response, get_operation_state,
    owner_hash_for_username, params_hash, portal_uploads_dir, record_broadcast,
    record_operation_state, recorded_broadcasts,
};
pub use sessions::{
    AUTO_RELOGIN_MESSAGE, ExpirePortalSessionJob, IDLE_MESSAGE, MANUAL_RELOGIN_MESSAGE,
    PORTAL_BACK_MESSAGE, RefreshPortalSessionJob, ResumeOfflineSessionJob,
};
pub use uploads::{FINAL_REFUSALS, ProcessPortalAssignmentUploadJob, ProcessPortalExamUploadJob};
