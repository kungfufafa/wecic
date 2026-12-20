use super::{AssignmentTarget, StorageError};
use jiff::{SignedDuration, Timestamp, ToSpan};
use laravel::cache;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStage {
    Connecting,
    Relogin,
    FetchingSchedule,
    FileReceived,
    PortalUploading,
    ValidationSucceeded,
    SubmissionSaved,
    Completed,
    Failed,
    Unverified,
}

impl OperationStage {
    pub fn is_final(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Unverified)
    }

    pub fn update(self) -> OperationUpdate {
        let (percent, message) = match self {
            Self::Connecting => (0, "Operasi disiapkan."),
            Self::Relogin => (5, "Masuk kembali ke portal."),
            Self::FetchingSchedule => (10, "Mengambil jadwal dari portal."),
            Self::FileReceived => (20, "File diterima server."),
            Self::PortalUploading => (55, "Mengirim file ke portal SIPANDAI."),
            Self::ValidationSucceeded => (80, "Portal SIPANDAI mengembalikan respons."),
            Self::SubmissionSaved => (100, "Submission tersimpan."),
            Self::Completed => (100, "Operasi selesai."),
            Self::Failed => (100, "Operasi gagal."),
            Self::Unverified => (
                100,
                "Status upload belum pasti. Periksa di portal sebelum mengunggah ulang.",
            ),
        };
        OperationUpdate {
            stage: self,
            percent,
            message: message.into(),
            detail: None,
            next_step: None,
            cache_keys: Vec::new(),
            sync_keys: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OperationUpdate {
    pub stage: OperationStage,
    pub percent: u8,
    pub message: String,
    pub detail: Option<String>,
    pub next_step: Option<String>,
    pub cache_keys: Vec<String>,
    pub sync_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PortalOperation {
    pub operation_id: String,
    #[serde(rename = "type")]
    pub operation_type: String,
    pub session_id: Option<String>,
    #[serde(flatten)]
    pub update: OperationUpdate,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Default)]
pub struct PortalOperationTracker;

impl PortalOperationTracker {
    pub async fn start(
        &self,
        operation_id: &str,
        operation_type: &str,
        session_id: Option<&str>,
    ) -> Result<(), StorageError> {
        let key = format!("portal_operation_{operation_id}");
        cache::put(
            &key,
            PortalOperation {
                operation_id: operation_id.into(),
                operation_type: operation_type.into(),
                session_id: session_id.map(str::to_owned),
                update: OperationStage::Connecting.update(),
                updated_at: Timestamp::now(),
            },
            1.hour(),
        )
        .await
        .map_err(|_| StorageError)
    }

    pub async fn progress(
        &self,
        operation_id: &str,
        mut update: OperationUpdate,
    ) -> Result<(), StorageError> {
        let key = format!("portal_operation_{operation_id}");
        let lock =
            cache::lock(&format!("{key}:mutation"), 10.seconds()).map_err(|_| StorageError)?;
        lock.block(5.seconds())
            .get(|| async {
                let mut operation: PortalOperation =
                    cache::get(&key).await?.unwrap_or(PortalOperation {
                        operation_id: operation_id.into(),
                        operation_type: "unknown".into(),
                        session_id: None,
                        update: OperationStage::Connecting.update(),
                        updated_at: Timestamp::now(),
                    });
                if !operation.update.stage.is_final() {
                    update.percent = update.percent.min(100);
                    operation.update = update;
                    operation.updated_at = Timestamp::now();
                    cache::put(&key, operation, 1.hour()).await?;
                }
                Ok(())
            })
            .await
            .map_err(|_| StorageError)
    }

    pub async fn get(&self, operation_id: &str) -> Result<Option<PortalOperation>, StorageError> {
        cache::get(&format!("portal_operation_{operation_id}"))
            .await
            .map_err(|_| StorageError)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadTarget {
    Assignment(AssignmentTarget),
    Exam(u64),
}

impl UploadTarget {
    pub(super) fn operation_type(self) -> &'static str {
        match self {
            Self::Assignment(_) => "assignment_upload",
            Self::Exam(_) => "exam_upload",
        }
    }

    fn key(self, owner: &str) -> String {
        let target = match self {
            Self::Assignment(target) => format!(
                "assignment:{}:{}:{}",
                target.course_id, target.discussion_id, target.meeting_number
            ),
            Self::Exam(id) => format!("exam:{id}"),
        };
        format!("portal_upload:{}:{target}", owner_key(owner))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct UploadLease {
    key: String,
    owner: String,
    pub operation_id: String,
    #[serde(default)]
    hold_until_release: bool,
}

#[derive(Clone, Copy)]
pub struct PortalUploadLocks {
    stale_after: SignedDuration,
    lease_duration: SignedDuration,
    hold_until_release: bool,
}

impl PortalUploadLocks {
    pub fn new(upload_time_limit: u64) -> Self {
        let limit = i64::try_from(upload_time_limit)
            .unwrap_or(i64::MAX / 2)
            .clamp(60, i64::MAX / 2);
        Self {
            stale_after: SignedDuration::from_secs(limit),
            lease_duration: SignedDuration::from_secs(600.max(limit.saturating_add(60))),
            hold_until_release: false,
        }
    }

    pub(crate) fn covering(self, window: Duration) -> Self {
        let mut locks = Self::new(
            self.stale_after
                .unsigned_abs()
                .as_secs()
                .max(window.as_secs().saturating_add(60)),
        );
        locks.hold_until_release = true;
        locks
    }

    pub async fn acquire(
        &self,
        owner: &str,
        target: UploadTarget,
        operation_id: &str,
    ) -> Result<Option<UploadLease>, StorageError> {
        let key = target.key(owner);
        let lock = cache::lock(&key, self.lease_duration).map_err(|_| StorageError)?;
        if !lock.acquire().await.map_err(|_| StorageError)? {
            let Some(current) = self.current(&key).await? else {
                return Ok(None);
            };
            if current.hold_until_release {
                return Ok(None);
            }
            let Some(snapshot) = PortalOperationTracker.get(&current.operation_id).await? else {
                return Ok(None);
            };
            if !snapshot.update.stage.is_final()
                && Timestamp::now().duration_since(snapshot.updated_at) <= self.stale_after
            {
                return Ok(None);
            }
            if !self.release(&current).await? || !lock.acquire().await.map_err(|_| StorageError)? {
                return Ok(None);
            }
        }
        let lease = UploadLease {
            key,
            owner: lock.owner().into(),
            operation_id: operation_id.into(),
            hold_until_release: self.hold_until_release,
        };
        if cache::put(
            &format!("{}:operation", lease.key),
            &lease,
            self.lease_duration,
        )
        .await
        .is_err()
        {
            let _ = lock.release().await;
            return Err(StorageError);
        }
        Ok(Some(lease))
    }

    pub async fn release(&self, lease: &UploadLease) -> Result<bool, StorageError> {
        cache::restore_lock(&lease.key, &lease.owner)
            .map_err(|_| StorageError)?
            .release()
            .await
            .map_err(|_| StorageError)
    }

    pub async fn running_operation_id(
        &self,
        owner: &str,
        target: UploadTarget,
    ) -> Result<Option<String>, StorageError> {
        Ok(self
            .current(&target.key(owner))
            .await?
            .map(|lease| lease.operation_id))
    }

    async fn current(&self, key: &str) -> Result<Option<UploadLease>, StorageError> {
        let current: Option<UploadLease> = cache::get(&format!("{key}:operation"))
            .await
            .map_err(|_| StorageError)?;
        let Some(lease) = current else {
            return Ok(None);
        };
        let lock = cache::restore_lock(key, &lease.owner).map_err(|_| StorageError)?;
        Ok(lock
            .is_owned()
            .await
            .map_err(|_| StorageError)?
            .then_some(lease))
    }
}

pub(super) fn owner_key(owner: &str) -> String {
    hex::encode(Sha256::digest(owner.as_bytes()))
}
