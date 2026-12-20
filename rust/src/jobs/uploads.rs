use std::collections::BTreeMap;
use std::path::Path;

use laravel::config::Section;
use laravel::queue::{Queueable, job};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{
    OperationState, delete_stored_file, dispatch_after_response, owner_hash_for_username,
    record_broadcast, record_operation_state, release_target_lock,
};
use crate::portal::{PortalClient, PortalSessionManager};

/// Portal refusal states that indicate a definitive upload failure rather than an
/// ambiguous transport interruption.
pub const FINAL_REFUSALS: &[&str] = &[
    "deadline_passed",
    "invalid_file",
    "file_too_large",
    "session_expired",
    "forbidden",
];

/// Processes an assignment upload after the HTTP response or on the `default` queue.
///
/// Mirrors `App\Jobs\ProcessPortalAssignmentUploadJob` (including `dispatchAfterResponse`
/// via [`Self::dispatch_after_response`]).
#[derive(Debug, Clone, Queueable)]
pub struct ProcessPortalAssignmentUploadJob {
    pub operation_id: String,
    pub session_token: String,
    pub meeting_id: i64,
    pub courses_id: i64,
    pub pertemuan: Option<i64>,
    pub stored_file_path: String,
    pub original_filename: String,
    pub target_lock_key: Option<String>,
    pub target_lock_owner: Option<String>,
    pub metadata: BTreeMap<String, Value>,
}

impl ProcessPortalAssignmentUploadJob {
    /// Runs this upload job as an after-response background task, mirroring
    /// PHP `ProcessPortalAssignmentUploadJob::dispatchAfterResponse(...)`.
    pub fn dispatch_after_response(self, config: PortalConfig) -> laravel::Result<()> {
        dispatch_after_response(async move { self.execute(&config).await })
    }

    pub async fn execute(self, config: &PortalConfig) -> laravel::Result<()> {
        let client = PortalClient::new(config.clone())?;
        let manager = PortalSessionManager::new(client);

        let result = async {
            let Some(session) = manager.get_session(&self.session_token).await? else {
                record_operation_state(
                    config,
                    &self.operation_id,
                    "",
                    "assignment_upload",
                    OperationState::STATUS_FAILED,
                    "session_expired",
                    "Sesi portal sudah berakhir sebelum upload dimulai.",
                    BTreeMap::new(),
                )
                .await?;
                return Ok::<(), laravel::Error>(());
            };

            let owner_hash = owner_hash_for_username(&session.username, config);

            record_operation_state(
                config,
                &self.operation_id,
                &owner_hash,
                "assignment_upload",
                OperationState::STATUS_RUNNING,
                "connecting",
                "Menghubungkan ke portal kampus untuk mengunggah tugas...",
                BTreeMap::from([
                    ("meeting_id".to_owned(), json!(self.meeting_id)),
                    ("courses_id".to_owned(), json!(self.courses_id)),
                    ("filename".to_owned(), json!(self.original_filename)),
                ]),
            )
            .await?;

            if !Path::new(&self.stored_file_path).exists() {
                record_operation_state(
                    config,
                    &self.operation_id,
                    &owner_hash,
                    "assignment_upload",
                    OperationState::STATUS_FAILED,
                    "missing_file",
                    "Berkas sementara untuk unggahan tugas tidak ditemukan.",
                    BTreeMap::new(),
                )
                .await?;
                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "upload.failed",
                    json!({
                        "operation_id": self.operation_id,
                        "kind": "assignment_upload",
                        "reason": "missing_file",
                    }),
                )
                .await?;
                return Ok(());
            }

            if !session.is_active || session.is_offline {
                record_operation_state(
                    config,
                    &self.operation_id,
                    &owner_hash,
                    "assignment_upload",
                    OperationState::STATUS_FAILED,
                    "session_expired",
                    "Sesi portal tidak aktif. Silakan login ulang lalu coba unggah kembali.",
                    BTreeMap::new(),
                )
                .await?;
                return Ok(());
            }

            // Mark unverified until the parallel SIPANDAI action layer is wired into
            // live multipart submission, ensuring we never claim a false positive.
            record_operation_state(
                config,
                &self.operation_id,
                &owner_hash,
                "assignment_upload",
                OperationState::STATUS_UNVERIFIED,
                "awaiting_verification",
                "Status unggahan tugas belum dapat diverifikasi dari portal.",
                BTreeMap::from([
                    ("meeting_id".to_owned(), json!(self.meeting_id)),
                    ("courses_id".to_owned(), json!(self.courses_id)),
                ]),
            )
            .await?;

            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "upload.updated",
                json!({
                    "operation_id": self.operation_id,
                    "kind": "assignment_upload",
                    "status": OperationState::STATUS_UNVERIFIED,
                }),
            )
            .await?;

            Ok(())
        }
        .await;

        let _ = delete_stored_file(Path::new(&self.stored_file_path));
        release_target_lock(
            self.target_lock_key.as_deref(),
            self.target_lock_owner.as_deref(),
        )
        .await;

        result
    }
}

#[job(
    name = "wecic::jobs::ProcessPortalAssignmentUploadJob",
    queue = "default",
    tries = 1
)]
impl ProcessPortalAssignmentUploadJob {
    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        self.execute(&config).await
    }
}

/// Processes an exam upload after the HTTP response or on the `default` queue.
///
/// Mirrors `App\Jobs\ProcessPortalExamUploadJob` (including `dispatchAfterResponse`
/// via [`Self::dispatch_after_response`]).
#[derive(Debug, Clone, Queueable)]
pub struct ProcessPortalExamUploadJob {
    pub operation_id: String,
    pub session_token: String,
    pub exam_id: i64,
    pub stored_file_path: String,
    pub original_filename: String,
    pub target_lock_key: Option<String>,
    pub target_lock_owner: Option<String>,
    pub metadata: BTreeMap<String, Value>,
}

impl ProcessPortalExamUploadJob {
    /// Runs this upload job as an after-response background task, mirroring
    /// PHP `ProcessPortalExamUploadJob::dispatchAfterResponse(...)`.
    pub fn dispatch_after_response(self, config: PortalConfig) -> laravel::Result<()> {
        dispatch_after_response(async move { self.execute(&config).await })
    }

    pub async fn execute(self, config: &PortalConfig) -> laravel::Result<()> {
        let client = PortalClient::new(config.clone())?;
        let manager = PortalSessionManager::new(client);

        let result = async {
            let Some(session) = manager.get_session(&self.session_token).await? else {
                record_operation_state(
                    config,
                    &self.operation_id,
                    "",
                    "exam_upload",
                    OperationState::STATUS_FAILED,
                    "session_expired",
                    "Sesi portal sudah berakhir sebelum upload ujian dimulai.",
                    BTreeMap::new(),
                )
                .await?;
                return Ok::<(), laravel::Error>(());
            };

            let owner_hash = owner_hash_for_username(&session.username, config);

            record_operation_state(
                config,
                &self.operation_id,
                &owner_hash,
                "exam_upload",
                OperationState::STATUS_RUNNING,
                "connecting",
                "Menghubungkan ke portal kampus untuk mengunggah jawaban ujian...",
                BTreeMap::from([
                    ("exam_id".to_owned(), json!(self.exam_id)),
                    ("filename".to_owned(), json!(self.original_filename)),
                ]),
            )
            .await?;

            if !Path::new(&self.stored_file_path).exists() {
                record_operation_state(
                    config,
                    &self.operation_id,
                    &owner_hash,
                    "exam_upload",
                    OperationState::STATUS_FAILED,
                    "missing_file",
                    "Berkas sementara untuk unggahan ujian tidak ditemukan.",
                    BTreeMap::new(),
                )
                .await?;
                record_broadcast(
                    &format!("portal-session.{}", self.session_token),
                    "upload.failed",
                    json!({
                        "operation_id": self.operation_id,
                        "kind": "exam_upload",
                        "reason": "missing_file",
                    }),
                )
                .await?;
                return Ok(());
            }

            if !session.is_active || session.is_offline {
                record_operation_state(
                    config,
                    &self.operation_id,
                    &owner_hash,
                    "exam_upload",
                    OperationState::STATUS_FAILED,
                    "session_expired",
                    "Sesi portal tidak aktif. Silakan login ulang lalu coba unggah kembali.",
                    BTreeMap::new(),
                )
                .await?;
                return Ok(());
            }

            record_operation_state(
                config,
                &self.operation_id,
                &owner_hash,
                "exam_upload",
                OperationState::STATUS_UNVERIFIED,
                "awaiting_verification",
                "Status unggahan ujian belum dapat diverifikasi dari portal.",
                BTreeMap::from([("exam_id".to_owned(), json!(self.exam_id))]),
            )
            .await?;

            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "upload.updated",
                json!({
                    "operation_id": self.operation_id,
                    "kind": "exam_upload",
                    "status": OperationState::STATUS_UNVERIFIED,
                }),
            )
            .await?;

            Ok(())
        }
        .await;

        let _ = delete_stored_file(Path::new(&self.stored_file_path));
        release_target_lock(
            self.target_lock_key.as_deref(),
            self.target_lock_owner.as_deref(),
        )
        .await;

        result
    }
}

#[job(
    name = "wecic::jobs::ProcessPortalExamUploadJob",
    queue = "default",
    tries = 1
)]
impl ProcessPortalExamUploadJob {
    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        self.execute(&config).await
    }
}
