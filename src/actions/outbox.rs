use super::operation::owner_key;
use super::{
    Attachment, AttendanceTarget, Fields, OperationStage, PortalOperationTracker,
    PortalUploadLocks, SipandaiSubmissionService, StorageError, UploadOutcome, UploadTarget,
};
use crate::config::filesystems::SHARED_PRIVATE_DISK;
use crate::config::portal::PortalConfig;
use crate::portal::PortalError;
use jiff::{SignedDuration, Timestamp, ToSpan};
use laravel::{cache, crypt, hash, storage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const ABANDONED: &str =
    "Pengiriman terhenti sebelum portal menjawab, jadi belum pasti file ini sudah diterima.";
const UNCERTAIN: &str = "Portal tidak memberi jawaban yang pasti.";
const EXPIRED: &str = "Tenggat sudah lewat sebelum portal kampus bisa diakses.";
const FLUSH_ADMISSION_WINDOW: Duration = Duration::from_secs(360);
const UNRESOLVED_UPLOAD_ATTEMPTS: i64 = 5;

pub(crate) fn unresolved_upload_exhausted(deadline: Option<Timestamp>, attempts: i64) -> bool {
    deadline.is_none() && attempts.saturating_add(1) >= UNRESOLVED_UPLOAD_ATTEMPTS
}

type RealtimeKeys = (Vec<String>, Vec<String>);

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum OutboxAction {
    Attendance {
        target: AttendanceTarget,
        fields: Fields,
    },
    Upload {
        target: UploadTarget,
        attachment: Attachment,
        fields: Fields,
    },
}

impl OutboxAction {
    fn name(&self) -> &'static str {
        match self {
            Self::Attendance { .. } => "attendance",
            Self::Upload { target, .. } => target.operation_type(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    Queued,
    Sending,
    Sent,
    Failed,
    Unverified,
    Expired,
}

impl OutboxStatus {
    fn pending(&self) -> bool {
        matches!(self, Self::Queued | Self::Sending)
    }
}

pub enum CredentialBinding {
    Legacy,
    Bound(String),
    Unverifiable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutboxItem {
    pub id: String,
    pub action: String,
    pub file_name: Option<String>,
    pub status: OutboxStatus,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub deadline_at: Option<Timestamp>,
    pub confirmed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub sent_at: Option<Timestamp>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    item: OutboxItem,
    credential: Option<String>,
    payload: Option<OutboxAction>,
    idempotency_key: Option<String>,
}

impl Entry {
    fn settle(&mut self, status: OutboxStatus, message: Option<&str>, now: Timestamp) {
        self.item.sent_at = (status == OutboxStatus::Sent).then_some(now);
        let clear_payload = status == OutboxStatus::Sent
            || !matches!(self.payload, Some(OutboxAction::Upload { .. }));
        self.item.status = status;
        self.item.attempts += 1;
        self.item.last_error = message.map(|message| message.chars().take(500).collect());
        self.item.updated_at = now;
        if clear_payload {
            self.payload = None;
        }
        self.credential = None;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OutboxError {
    #[error("Portal outbox is disabled")]
    Disabled,
    #[error(transparent)]
    Storage(#[from] StorageError),
}

#[derive(Clone)]
pub struct PortalOutbox {
    enabled: bool,
    retention: SignedDuration,
    uploads: PortalUploadLocks,
    update_keys: Arc<BTreeMap<String, RealtimeKeys>>,
}

impl PortalOutbox {
    pub fn new(config: &PortalConfig) -> Self {
        Self {
            enabled: config.outbox.enabled,
            retention: SignedDuration::from_hours(i64::from(config.outbox.retention_days) * 24),
            uploads: PortalUploadLocks::new(
                config
                    .actions
                    .upload_time_limit
                    .max(config.actions.upload_request_timeout),
            ),
            update_keys: Arc::new(
                ["assignments", "dashboard", "exams"]
                    .into_iter()
                    .filter_map(|name| {
                        config.datasets.get(name).map(|dataset| {
                            (
                                name.to_owned(),
                                (dataset.cache_keys.clone(), dataset.sync_keys.clone()),
                            )
                        })
                    })
                    .collect(),
            ),
        }
    }

    pub async fn queue(
        &self,
        owner: &str,
        action: OutboxAction,
        credential: CredentialBinding,
        deadline: Option<Timestamp>,
        idempotency_key: Option<&str>,
    ) -> Result<OutboxItem, OutboxError> {
        if !self.enabled {
            return Err(OutboxError::Disabled);
        }
        let now = Timestamp::now();
        let deadline = if matches!(action, OutboxAction::Attendance { .. }) {
            deadline.or_else(|| {
                let local = now.to_zoned_datetime(jiff::tz::offset(7).to_time_zone());
                local
                    .with()
                    .hour(23)
                    .minute(59)
                    .second(59)
                    .subsec_nanosecond(0)
                    .build()
                    .ok()
                    .map(|end| end.timestamp())
            })
        } else {
            deadline
        };
        let idempotency_key = idempotency_key.filter(|key| !key.is_empty()).map(owner_key);
        let item = self
            .mutate(owner, |entries| {
                entries.retain(|_, entry| {
                    entry.item.status.pending()
                        || now.duration_since(entry.item.updated_at) <= self.retention
                });
                if let Some(key) = &idempotency_key
                    && let Some(existing) = entries.values().find(|entry| {
                        entry.item.action == action.name()
                            && entry.idempotency_key.as_ref() == Some(key)
                    })
                {
                    return existing.item.clone();
                }
                let id = new_id();
                let item = OutboxItem {
                    id: id.clone(),
                    action: action.name().into(),
                    file_name: match &action {
                        OutboxAction::Upload { attachment, .. } => {
                            Some(attachment.filename.clone())
                        }
                        _ => None,
                    },
                    status: OutboxStatus::Queued,
                    attempts: 0,
                    last_error: None,
                    deadline_at: deadline,
                    confirmed_at: None,
                    created_at: now,
                    updated_at: now,
                    sent_at: None,
                };
                let credential = match credential {
                    CredentialBinding::Legacy => None,
                    CredentialBinding::Bound(binding) => Some(binding),
                    CredentialBinding::Unverifiable => Some(String::new()),
                };
                entries.insert(
                    id,
                    Entry {
                        item: item.clone(),
                        credential,
                        payload: Some(action),
                        idempotency_key,
                    },
                );
                item
            })
            .await?;
        Ok(item)
    }

    pub async fn items(&self, owner: &str) -> Result<Vec<OutboxItem>, StorageError> {
        let now = Timestamp::now();
        let mut items: Vec<_> = self
            .read(owner)
            .await?
            .into_values()
            .map(|entry| entry.item)
            .filter(|item| {
                item.status.pending()
                    || now.duration_since(item.updated_at) <= SignedDuration::from_hours(7 * 24)
            })
            .collect();
        items.sort_unstable_by_key(|item| {
            (!item.status.pending(), std::cmp::Reverse(item.created_at))
        });
        items.truncate(50);
        Ok(items)
    }

    pub async fn cancel(&self, owner: &str, id: &str) -> Result<bool, StorageError> {
        self.mutate(owner, |entries| {
            entries
                .get(id)
                .is_some_and(|entry| entry.item.status == OutboxStatus::Queued)
                && entries.remove(id).is_some()
        })
        .await
    }

    pub async fn confirm_for_credential(
        &self,
        owner: &str,
        binding: Option<&str>,
    ) -> Result<usize, StorageError> {
        self.mutate(owner, |entries| {
            let now = Timestamp::now();
            let mut changed = 0;
            for entry in entries.values_mut().filter(|entry| {
                entry.item.status == OutboxStatus::Queued && entry.item.confirmed_at.is_none()
            }) {
                if entry
                    .credential
                    .as_deref()
                    .is_none_or(|hash| !hash.is_empty() && binding == Some(hash))
                {
                    entry.item.confirmed_at = Some(now);
                    changed += 1;
                }
            }
            changed
        })
        .await
    }

    pub(crate) async fn verify_login_password(
        &self,
        owner: &str,
        password: &str,
    ) -> Result<bool, StorageError> {
        let entries = self.read(owner).await?;
        if !entries.values().any(|entry| entry.item.status.pending()) {
            return Ok(false);
        }
        let mut verdicts = BTreeMap::new();
        for entry in entries.into_values().filter(|entry| {
            entry.item.status == OutboxStatus::Queued && entry.item.confirmed_at.is_none()
        }) {
            if let Some(binding) = entry.credential
                && !verdicts.contains_key(&binding)
            {
                verdicts.insert(
                    binding.clone(),
                    !binding.is_empty() && hash::check(password, &binding).await,
                );
            }
        }
        self.mutate(owner, |entries| {
            let now = Timestamp::now();
            let mut pending = false;
            for entry in entries.values_mut().filter(|entry| entry.item.status.pending()) {
                if entry.item.status == OutboxStatus::Queued && entry.item.confirmed_at.is_none() {
                    match entry.credential.as_deref().map(|binding| verdicts.get(binding)) {
                        None | Some(Some(true)) => entry.item.confirmed_at = Some(now),
                        Some(Some(false)) => {
                            entry.settle(OutboxStatus::Failed, Some("Tidak dikirim: antrean ini dibuat dengan password yang berbeda dari password portal yang berlaku sekarang."), now);
                            continue;
                        }
                        Some(None) => continue,
                    }
                }
                pending = true;
            }
            pending
        }).await
    }

    pub async fn flush(
        &self,
        service: &SipandaiSubmissionService,
        owner: &str,
        token: &str,
        session_id: Option<&str>,
    ) -> Result<Vec<OutboxItem>, StorageError> {
        if !self.enabled {
            return Ok(Vec::new());
        }
        let lock = cache::lock(
            &format!("portal_outbox_flush:{}", owner_key(owner)),
            flush_lease(service),
        )
        .map_err(|_| StorageError)?;
        lock.get(|| async {
            Ok(Box::pin(self.flush_locked(service, owner, token, session_id)).await)
        })
        .await
        .map_err(|_| StorageError)?
        .unwrap_or_else(|| Ok(Vec::new()))
    }

    async fn flush_locked(
        &self,
        service: &SipandaiSubmissionService,
        owner: &str,
        token: &str,
        session_id: Option<&str>,
    ) -> Result<Vec<OutboxItem>, StorageError> {
        let started = std::time::Instant::now();
        let mut settled = self.recover(owner).await?;
        let mut queued: Vec<_> = self
            .read(owner)
            .await?
            .into_values()
            .map(|entry| entry.item)
            .filter(|item| item.status == OutboxStatus::Queued && item.confirmed_at.is_some())
            .collect();
        queued.sort_unstable_by_key(|item| {
            (
                item.deadline_at.is_none(),
                item.deadline_at,
                item.created_at,
            )
        });
        for item in queued {
            if started.elapsed() >= FLUSH_ADMISSION_WINDOW {
                break;
            }
            let Some(action) = self.claim(owner, &item.id).await? else {
                continue;
            };
            let outcome = match action {
                OutboxAction::Attendance { target, fields } => {
                    match service.submit_attendance(token, target, fields).await {
                        Ok(status) if status.is_success() => Completion::Sent,
                        Ok(_) => Completion::Failed("Absensi gagal dicatat."),
                        Err(PortalError::SessionExpired) => Completion::SessionExpired,
                        Err(_) => Completion::Failed("Portal tidak menjawab saat absensi dikirim."),
                    }
                }
                OutboxAction::Upload {
                    target,
                    attachment,
                    fields,
                } => {
                    let operation = self
                        .prepare_upload(service, owner, target, session_id)
                        .await?;
                    match operation {
                        Some(lease) => {
                            let exists = self.read(owner).await.map(|entries| {
                                entries
                                    .get(&item.id)
                                    .is_some_and(|entry| entry.item.status == OutboxStatus::Sending)
                            });
                            let completion = match exists {
                                Ok(true) => completion(
                                    self.run_upload(
                                        service,
                                        token,
                                        target,
                                        attachment,
                                        fields,
                                        &lease.operation_id,
                                    )
                                    .await,
                                ),
                                Ok(false) => Completion::Deferred,
                                Err(error) => {
                                    self.uploads.release(&lease).await?;
                                    return Err(error);
                                }
                            };
                            self.uploads.release(&lease).await?;
                            completion
                        }
                        None => Completion::Deferred,
                    }
                }
            };
            let stop = matches!(outcome, Completion::SessionExpired);
            if let Some(item) = self.finish(owner, &item.id, outcome).await? {
                settled.push(item);
            }
            if stop {
                break;
            }
        }
        Ok(settled)
    }

    pub async fn upload_now(
        &self,
        service: &SipandaiSubmissionService,
        context: UploadContext<'_>,
        target: UploadTarget,
        attachment: Attachment,
        fields: Fields,
    ) -> Result<OnlineUpload, StorageError> {
        let Some(lease) = self
            .prepare_upload(service, context.owner, target, context.session_id)
            .await?
        else {
            return Ok(OnlineUpload::Busy(
                self.uploads
                    .running_operation_id(context.owner, target)
                    .await?,
            ));
        };
        let superseded_ids: Vec<_> = match self.read(context.owner).await {
            Ok(entries) => entries
                .into_iter()
                .filter_map(|(id, entry)| pending_upload(&entry, target).then_some(id))
                .collect(),
            Err(error) => {
                let _ = PortalOperationTracker
                    .progress(&lease.operation_id, OperationStage::Failed.update())
                    .await;
                self.uploads.release(&lease).await?;
                return Err(error);
            }
        };
        let result = self
            .run_upload(
                service,
                context.token,
                target,
                attachment,
                fields,
                &lease.operation_id,
            )
            .await;
        let superseded = match result {
            Ok(UploadOutcome::Uploaded) => {
                self.mutate(context.owner, |entries| {
                    for id in &superseded_ids {
                        if entries
                            .get(id)
                            .is_some_and(|entry| entry.item.status.pending())
                        {
                            entries.remove(id);
                        }
                    }
                })
                .await
            }
            Ok(UploadOutcome::Unverified) => {
                self.mutate(context.owner, |entries| {
                    let now = Timestamp::now();
                    for id in &superseded_ids {
                        if let Some(entry) = entries
                            .get_mut(id)
                            .filter(|entry| entry.item.status.pending())
                        {
                            entry.settle(OutboxStatus::Unverified, Some(UNCERTAIN), now);
                        }
                    }
                })
                .await
            }
            _ => Ok(()),
        };
        self.uploads.release(&lease).await?;
        superseded?;
        Ok(OnlineUpload::Finished {
            operation_id: lease.operation_id,
            result,
        })
    }

    async fn prepare_upload(
        &self,
        service: &SipandaiSubmissionService,
        owner: &str,
        target: UploadTarget,
        session_id: Option<&str>,
    ) -> Result<Option<super::UploadLease>, StorageError> {
        let id = new_id();
        let Some(lease) = self
            .uploads
            .covering(service.upload_window())
            .acquire(owner, target, &id)
            .await?
        else {
            return Ok(None);
        };
        if PortalOperationTracker
            .start(&id, target.operation_type(), session_id)
            .await
            .is_err()
        {
            let _ = self.uploads.release(&lease).await;
            return Err(StorageError);
        }
        Ok(Some(lease))
    }

    async fn run_upload(
        &self,
        service: &SipandaiSubmissionService,
        token: &str,
        target: UploadTarget,
        attachment: Attachment,
        fields: Fields,
        id: &str,
    ) -> Result<UploadOutcome, PortalError> {
        let progress = async |stage: OperationStage| {
            let _ = PortalOperationTracker.progress(id, stage.update()).await;
        };
        let result = Box::pin(async {
            match target {
                UploadTarget::Assignment(target) => {
                    service
                        .submit_assignment(token, target, attachment, fields, progress)
                        .await
                }
                UploadTarget::Exam(id) => {
                    service
                        .submit_exam(token, id, attachment, fields, progress)
                        .await
                }
            }
        })
        .await;
        let stage = match result {
            Ok(UploadOutcome::Uploaded) => OperationStage::Completed,
            Ok(UploadOutcome::Unverified) => OperationStage::Unverified,
            _ => OperationStage::Failed,
        };
        let mut update = stage.update();
        if stage == OperationStage::Completed {
            let (datasets, cache_key, sync_key): (&[&str], _, _) = match target {
                UploadTarget::Assignment(target) => (
                    &["assignments", "dashboard"],
                    format!(
                        "/api/meeting/{}?courses_id={}",
                        target.discussion_id, target.course_id
                    ),
                    "meeting-show",
                ),
                UploadTarget::Exam(id) => (&["exams"], format!("/api/exam/{id}"), "exam-show"),
            };
            for dataset in datasets {
                if let Some((cache_keys, sync_keys)) = self.update_keys.get(*dataset) {
                    for key in cache_keys {
                        if !update.cache_keys.contains(key) {
                            update.cache_keys.push(key.clone());
                        }
                    }
                    for key in sync_keys {
                        if !update.sync_keys.contains(key) {
                            update.sync_keys.push(key.clone());
                        }
                    }
                }
            }
            update.cache_keys.push(cache_key);
            if !update.sync_keys.iter().any(|key| key == sync_key) {
                update.sync_keys.push(sync_key.into());
            }
        }
        let _ = PortalOperationTracker.progress(id, update).await;
        result
    }

    pub(super) async fn claim(
        &self,
        owner: &str,
        id: &str,
    ) -> Result<Option<OutboxAction>, StorageError> {
        self.mutate(owner, |entries| {
            let entry = entries.get_mut(id)?;
            if entry.item.status != OutboxStatus::Queued || entry.item.confirmed_at.is_none() {
                return None;
            }
            let now = Timestamp::now();
            if entry
                .item
                .deadline_at
                .is_some_and(|deadline| deadline <= now)
            {
                entry.settle(OutboxStatus::Expired, Some(EXPIRED), now);
                return None;
            }
            entry.item.status = OutboxStatus::Sending;
            entry.item.updated_at = now;
            entry.payload.clone()
        })
        .await
    }

    async fn recover(&self, owner: &str) -> Result<Vec<OutboxItem>, StorageError> {
        self.mutate(owner, |entries| {
            let now = Timestamp::now();
            let mut settled = Vec::new();
            for entry in entries.values_mut() {
                if entry.item.status == OutboxStatus::Sending {
                    if matches!(entry.payload, Some(OutboxAction::Attendance { .. })) {
                        entry.item.status = OutboxStatus::Queued;
                        entry.item.updated_at = now;
                    } else {
                        entry.settle(OutboxStatus::Unverified, Some(ABANDONED), now);
                        settled.push(entry.item.clone());
                    }
                }
                if entry.item.status == OutboxStatus::Queued
                    && (entry
                        .item
                        .deadline_at
                        .is_some_and(|deadline| deadline <= now)
                        || now.duration_since(entry.item.created_at) > self.retention)
                {
                    entry.settle(OutboxStatus::Expired, Some(EXPIRED), now);
                    settled.push(entry.item.clone());
                }
            }
            settled
        })
        .await
    }

    async fn finish(
        &self,
        owner: &str,
        id: &str,
        completion: Completion,
    ) -> Result<Option<OutboxItem>, StorageError> {
        self.mutate(owner, |entries| {
            let entry = entries.get_mut(id)?;
            if entry.item.status != OutboxStatus::Sending {
                return None;
            }
            let now = Timestamp::now();
            let (status, message) = match completion {
                Completion::Sent => (OutboxStatus::Sent, None),
                Completion::Unverified => (OutboxStatus::Unverified, Some(UNCERTAIN)),
                Completion::Failed(message) => (OutboxStatus::Failed, Some(message)),
                Completion::Deferred | Completion::SessionExpired => {
                    entry.item.status = OutboxStatus::Queued;
                    entry.item.updated_at = now;
                    return None;
                }
            };
            entry.settle(status, message, now);
            Some(entry.item.clone())
        })
        .await
    }

    async fn read(&self, owner: &str) -> Result<BTreeMap<String, Entry>, StorageError> {
        read_entries(&queue_path(owner))
            .await
            .map_err(|_| StorageError)
    }

    async fn mutate<T>(
        &self,
        owner: &str,
        apply: impl FnOnce(&mut BTreeMap<String, Entry>) -> T,
    ) -> Result<T, StorageError> {
        let path = queue_path(owner);
        let lock =
            cache::lock(&format!("{path}:mutation"), 60.seconds()).map_err(|_| StorageError)?;
        lock.block(5.seconds())
            .get(|| async {
                let mut entries = read_entries(&path).await?;
                let result = apply(&mut entries);
                let payload = crypt::encrypt_string(&serde_json::to_string(&entries)?)?;
                storage::disk("local")?.put(&path, payload).await?;
                Ok(result)
            })
            .await
            .map_err(|_| StorageError)
    }
}

pub struct UploadContext<'a> {
    pub owner: &'a str,
    pub token: &'a str,
    pub session_id: Option<&'a str>,
}

#[derive(Debug)]
pub enum OnlineUpload {
    Busy(Option<String>),
    Finished {
        operation_id: String,
        result: Result<UploadOutcome, PortalError>,
    },
}

enum Completion {
    Sent,
    Failed(&'static str),
    Unverified,
    Deferred,
    SessionExpired,
}

fn pending_upload(entry: &Entry, target: UploadTarget) -> bool {
    entry.item.status.pending()
        && matches!(entry.payload, Some(OutboxAction::Upload { target: queued, .. }) if queued == target)
}

fn flush_lease(service: &SipandaiSubmissionService) -> SignedDuration {
    let seconds = FLUSH_ADMISSION_WINDOW
        .saturating_add(service.upload_window().max(service.attendance_window()))
        .saturating_add(Duration::from_secs(60))
        .as_secs()
        .clamp(660, i64::MAX as u64 / 2);
    SignedDuration::from_secs(seconds as i64)
}

fn completion(result: Result<UploadOutcome, PortalError>) -> Completion {
    match result {
        Ok(UploadOutcome::Uploaded) => Completion::Sent,
        Ok(UploadOutcome::Unverified) => Completion::Unverified,
        Ok(UploadOutcome::AlreadyUploaded) => Completion::Failed("File sudah pernah diupload."),
        Ok(UploadOutcome::DeadlinePassed) => {
            Completion::Failed("Batas waktu pengumpulan sudah lewat.")
        }
        Ok(UploadOutcome::NotUploaded) => Completion::Failed("File belum masuk ke portal."),
        Err(PortalError::SessionExpired) => Completion::SessionExpired,
        _ => Completion::Failed("Portal menolak kiriman."),
    }
}

fn new_id() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

fn queue_path(owner: &str) -> String {
    format!("portal-outbox/{}.json.enc", owner_key(owner))
}

pub(crate) async fn erase_local_outbox(owner: &str) -> laravel::Result<()> {
    let path = queue_path(owner);
    cache::lock(&format!("{path}:mutation"), 60.seconds())?
        .block(5.seconds())
        .get(|| async { storage::disk("local")?.delete(&path).await })
        .await?;
    Ok(())
}

pub(crate) fn attachment_disk() -> laravel::Result<storage::Disk> {
    let config = laravel::config();
    if config.filesystems.disks.contains_key(SHARED_PRIVATE_DISK) {
        storage::disk(SHARED_PRIVATE_DISK)
    } else {
        storage::disk("local")
    }
}

async fn read_entries(path: &str) -> laravel::Result<BTreeMap<String, Entry>> {
    let disk = storage::disk("local")?;
    if !disk.exists(path).await? {
        return Ok(BTreeMap::new());
    }
    let encrypted = disk.get(path).await?;
    let payload = crypt::decrypt_string(std::str::from_utf8(&encrypted)?)?;
    Ok(serde_json::from_str(&payload)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portal::PortalClient;
    use laravel::config::Env;

    #[test]
    fn flush_lease_covers_a_late_start_and_all_redirects_and_verification() {
        let mut config = PortalConfig::from_env(&Env::default());
        config.actions.upload_request_timeout = 120;
        config.request_timeout = 30;
        let client = PortalClient::new(config.clone()).unwrap();
        let service = SipandaiSubmissionService::new(client, &config);
        assert_eq!(
            service.upload_window(),
            Duration::from_secs(7 * 120 + 12 * 30)
        );
        assert_eq!(
            flush_lease(&service),
            SignedDuration::from_secs(360 + 7 * 120 + 12 * 30 + 60)
        );
    }

    #[test]
    fn uncertain_and_failed_uploads_keep_the_attachment_but_are_not_pending() {
        let now = Timestamp::now();
        let mut entry = Entry {
            item: OutboxItem {
                id: "id".into(),
                action: "exam_upload".into(),
                file_name: Some("answer.pdf".into()),
                status: OutboxStatus::Sending,
                attempts: 0,
                last_error: None,
                deadline_at: None,
                confirmed_at: Some(now),
                created_at: now,
                updated_at: now,
                sent_at: None,
            },
            credential: None,
            payload: Some(OutboxAction::Upload {
                target: UploadTarget::Exam(1),
                attachment: Attachment {
                    filename: "answer.pdf".into(),
                    mime_type: "application/pdf".into(),
                    bytes: b"answer".to_vec(),
                },
                fields: Fields::new(),
            }),
            idempotency_key: None,
        };
        for status in [
            OutboxStatus::Unverified,
            OutboxStatus::Failed,
            OutboxStatus::Expired,
        ] {
            entry.settle(status, Some(UNCERTAIN), now);
            assert!(!entry.item.status.pending());
            assert!(
                matches!(&entry.payload, Some(OutboxAction::Upload { attachment, .. }) if attachment.bytes == b"answer")
            );
        }
        entry.settle(OutboxStatus::Sent, None, now);
        assert!(entry.payload.is_none());
    }
}
