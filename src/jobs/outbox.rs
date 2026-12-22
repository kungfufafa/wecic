use std::path::{Component, Path};
use std::time::Instant;

use laravel::cache;
use laravel::config::Section;
use laravel::crypt::Encrypted;
use laravel::db::values;
use laravel::queue::{Queueable, job};
use laravel::time::{Dates, SignedDuration, ToSpan};
use laravel::{db, hash};
use serde_json::{Value, json};

use crate::actions::{
    AssignmentTarget, Attachment, AttendanceTarget, Fields, PortalOutbox, PortalUploadLocks,
    SipandaiSubmissionService, UploadOutcome, UploadTarget,
};
use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{record_broadcast, store_and_dispatch_notifications};
use crate::models::{PortalOfflineAccount, PortalOutboxItem};
use crate::notifications::{NotificationPayload, Urgency};
use crate::portal::{PortalClient, PortalError, PortalSessionManager};
use crate::snapshots::{
    AssignmentTargetLookup, OfflineAccess, PortalDatasetBuilder, SnapshotError, SnapshotStore,
};

struct OutboxPortal {
    submission: SipandaiSubmissionService,
    datasets: PortalDatasetBuilder,
}

impl OutboxPortal {
    fn new(config: &PortalConfig, client: PortalClient, sessions: PortalSessionManager) -> Self {
        Self {
            submission: SipandaiSubmissionService::new(client.clone(), config),
            datasets: PortalDatasetBuilder::new(config.clone(), client, sessions),
        }
    }
}

/// Background outbox sender for a single offline account with usable credentials.
///
/// Mirrors `App\Jobs\SendPortalOutboxJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct SendPortalOutboxJob {
    pub account_id: i64,
}

impl SendPortalOutboxJob {
    #[must_use]
    pub const fn new(account_id: i64) -> Self {
        Self { account_id }
    }

    #[must_use]
    pub fn attempt_key(account_id: i64) -> String {
        format!("portal_outbox_send_attempt_{account_id}")
    }

    async fn send(self, config: &PortalConfig, client: PortalClient) -> laravel::Result<()> {
        let Some(account) = PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::id.eq(self.account_id))
            .filter(PortalOfflineAccount::with_usable_credentials(i64::from(
                config.background_sync.credential_days,
            )))
            .first()
            .await?
        else {
            return Ok(());
        };

        let pending_count = PortalOutboxItem::query()
            .filter(PortalOutboxItem::for_owner(&account.owner_hash))
            .filter(PortalOutboxItem::pending())
            .count()
            .await?;
        if pending_count == 0 {
            return Ok(());
        }

        let Some(creds_val) = account.credentials.as_deref() else {
            return Ok(());
        };
        let username = creds_val["username"].as_str().unwrap_or("").to_owned();
        let password = creds_val["password"].as_str().unwrap_or("").to_owned();
        if username.is_empty() || password.is_empty() {
            return Ok(());
        }

        let manager = PortalSessionManager::new(client.clone());
        let offline = OfflineAccess::new(
            config.clone(),
            manager.clone(),
            laravel::config().app.key.as_deref(),
        );
        if offline.owner_for_username(&username) != account.owner_hash {
            return Ok(());
        }

        let (token, _) = match manager.create_session(&username, &password, false).await {
            Ok(session) => session,
            Err(PortalError::CredentialsRefused) => {
                if let Some(mut current) = PortalOfflineAccount::find(self.account_id).await?
                    && current.credentials.as_deref() == account.credentials.as_deref()
                {
                    current
                        .update()
                        .credentials_rejected_at(laravel::now().timestamp())
                        .credentials(None::<Encrypted<Value>>)
                        .await?;
                }
                return Ok(());
            }
            Err(_) => return Ok(()),
        };

        let flush_result = async {
            let current = PortalOfflineAccount::find(self.account_id).await?;
            if current.is_some_and(|current| {
                current.owner_hash == account.owner_hash
                    && current.background_sync_enabled_at.is_some()
                    && current.credentials.as_deref() == account.credentials.as_deref()
            }) {
                let portal = OutboxPortal::new(config, client, manager.clone());
                FlushPortalOutboxJob::new(token.clone(), false)
                    .run_for_owner(&account.owner_hash, config, &portal, Some(&password))
                    .await?;
            }
            Ok(())
        }
        .await;

        let _ = manager.destroy_session(&token).await;
        flush_result
    }
}

#[job(
    name = "wecic::jobs::SendPortalOutboxJob",
    queue = "default",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl SendPortalOutboxJob {
    fn unique_id(&self) -> String {
        self.account_id.to_string()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.outbox.enabled
            || !config.background_sync.enabled
            || !config.archive.enabled
            || config.demo
        {
            return Ok(());
        }
        let client = PortalClient::new((*config).clone())?;
        self.send(&config, client).await
    }
}

/// Flushes queued offline outbox items for an online portal session.
///
/// Mirrors `App\Jobs\FlushPortalOutboxJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct FlushPortalOutboxJob {
    pub session_token: String,
    pub follow_ups: bool,
    pub attempt: u32,
    pub run_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

impl FlushPortalOutboxJob {
    pub const MAX_ATTEMPTS: u32 = 5;
    pub const RETRY_DELAY_SECONDS: i64 = 60;
    pub const LOCK_TTL_SECONDS: i64 = 660;

    #[must_use]
    pub fn new(session_token: impl Into<String>, follow_ups: bool) -> Self {
        Self::with_attempt(session_token, follow_ups, 1)
    }

    pub(crate) async fn dispatch_after_login(
        token: &str,
        owner: &str,
        password: &str,
        session_id: String,
    ) -> laravel::Result<()> {
        let config = laravel::config();
        let config = config.section::<PortalConfig>();
        if !config.outbox.enabled {
            return Ok(());
        }
        let mut refused = Vec::new();
        for item in queued_for_flush(owner).await? {
            if item.confirmed_at.is_some() {
                continue;
            }
            if let Some(hash) = &item.credential_hash
                && !hash::check(password, hash).await
            {
                let reason = "Antrean dibuat dengan kata sandi yang berbeda dari kata sandi portal saat ini.";
                if settle(
                    &item,
                    PortalOutboxItem::STATUS_QUEUED,
                    PortalOutboxItem::STATUS_FAILED,
                    Some(reason),
                )
                .await?
                {
                    refused.push(item_notification(
                        &item,
                        PortalOutboxItem::STATUS_FAILED,
                        Some(reason),
                    ));
                }
                continue;
            }
            db::table("portal_outbox_items")
                .filter(PortalOutboxItem::id.eq(item.id))
                .filter(PortalOutboxItem::queued())
                .filter(PortalOutboxItem::confirmed_at.is_null())
                .update(values! {"confirmed_at": laravel::now().timestamp()})
                .await?;
        }
        if !refused.is_empty() {
            store_and_dispatch_notifications(owner, &refused).await?;
        }
        let local_pending = PortalOutbox::new(config)
            .verify_login_password(owner, password)
            .await?;
        if local_pending
            || PortalOutboxItem::query()
                .filter(PortalOutboxItem::for_owner(owner))
                .filter(PortalOutboxItem::pending())
                .exists()
                .await?
        {
            let mut job = Self::new(token, true);
            job.session_id = Some(session_id);
            job.dispatch().await?;
        }
        Ok(())
    }

    #[must_use]
    pub fn with_attempt(session_token: impl Into<String>, follow_ups: bool, attempt: u32) -> Self {
        Self {
            session_token: session_token.into(),
            follow_ups,
            attempt: attempt.max(1),
            run_id: hex::encode(rand::random::<[u8; 16]>()),
            session_id: None,
        }
    }

    #[must_use]
    pub fn lock_key(owner_hash: &str) -> String {
        format!("portal_outbox_flush_{owner_hash}")
    }

    async fn run_for_owner(
        &self,
        owner_hash: &str,
        config: &PortalConfig,
        portal: &OutboxPortal,
        password: Option<&str>,
    ) -> laravel::Result<()> {
        let lock_key = Self::lock_key(owner_hash);
        let lock = cache::lock(&lock_key, SignedDuration::from_secs(Self::LOCK_TTL_SECONDS))?;

        if !lock.acquire().await? {
            return Ok(());
        }

        let result = self
            .flush_locked(owner_hash, config, portal, password)
            .await;
        let _ = lock.release().await;
        result
    }

    async fn flush_locked(
        &self,
        owner_hash: &str,
        config: &PortalConfig,
        portal: &OutboxPortal,
        password: Option<&str>,
    ) -> laravel::Result<()> {
        let abandoned_before = laravel::now()
            .minus(Self::LOCK_TTL_SECONDS.seconds())
            .timestamp();
        let abandoned = PortalOutboxItem::query()
            .filter(PortalOutboxItem::for_owner(owner_hash))
            .filter(PortalOutboxItem::status.eq(PortalOutboxItem::STATUS_SENDING))
            .filter(PortalOutboxItem::updated_at.le(abandoned_before))
            .get()
            .await?;

        let mut recovered_notifications = Vec::new();
        for item in abandoned {
            let reason = "Pengiriman sebelumnya terhenti sebelum sempat dikonfirmasi.";
            if !settle(
                &item,
                PortalOutboxItem::STATUS_SENDING,
                PortalOutboxItem::STATUS_UNVERIFIED,
                Some(reason),
            )
            .await?
            {
                continue;
            }
            recovered_notifications.push(NotificationPayload {
                kind: "outbox_unverified".to_owned(),
                dataset: Some("outbox".to_owned()),
                record_key: Some(format!("outbox:{}", item.id)),
                dedupe_key: format!("outbox_unverified:{}", item.id),
                title: format!(
                    "Status {} belum dapat dipastikan",
                    item.subject.as_deref().unwrap_or(&item.action)
                ),
                body: Some(reason.to_owned()),
                url: Some("/outbox".to_owned()),
                urgency: Urgency::Critical,
            });
        }
        if !recovered_notifications.is_empty() {
            store_and_dispatch_notifications(owner_hash, &recovered_notifications).await?;
        }

        let queued = queued_for_flush(owner_hash).await?;

        let started = Instant::now();
        let budget_secs = config.outbox.flush_start_budget.max(1);
        let mut expired_count = 0usize;
        let mut deferred_count = 0usize;
        let mut sent_count = 0usize;
        let mut notifications = Vec::new();

        for item in queued {
            let now = laravel::now().timestamp();
            let deadline_passed = item.deadline_at.is_some_and(|deadline| deadline <= now);
            if deadline_passed {
                let reason = "Tenggat waktu sudah lewat sebelum terkirim.";
                if !settle(
                    &item,
                    PortalOutboxItem::STATUS_QUEUED,
                    PortalOutboxItem::STATUS_EXPIRED,
                    Some(reason),
                )
                .await?
                {
                    continue;
                }
                expired_count += 1;
                notifications.push(NotificationPayload {
                    kind: "outbox_expired".to_owned(),
                    dataset: Some("outbox".to_owned()),
                    record_key: Some(format!("outbox:{}", item.id)),
                    dedupe_key: format!("outbox_expired:{}", item.id),
                    title: format!(
                        "{} melewati tenggat",
                        item.subject.as_deref().unwrap_or(&item.action)
                    ),
                    body: Some(reason.to_owned()),
                    url: Some("/outbox".to_owned()),
                    urgency: Urgency::Critical,
                });
                continue;
            }

            if item.confirmed_at.is_none() {
                let Some(password) = password else { continue };
                if let Some(hash) = &item.credential_hash
                    && !hash::check(password, hash).await
                {
                    let reason = "Antrean dibuat dengan kata sandi yang berbeda dari kata sandi portal saat ini.";
                    if settle(
                        &item,
                        PortalOutboxItem::STATUS_QUEUED,
                        PortalOutboxItem::STATUS_FAILED,
                        Some(reason),
                    )
                    .await?
                    {
                        notifications.push(item_notification(
                            &item,
                            PortalOutboxItem::STATUS_FAILED,
                            Some(reason),
                        ));
                    }
                    continue;
                }
            }

            if started.elapsed().as_secs() >= budget_secs {
                deferred_count += 1;
                continue;
            }

            if db::table("portal_outbox_items")
                .filter(PortalOutboxItem::id.eq(item.id))
                .filter(PortalOutboxItem::queued())
                .update(values! {
                    "status": PortalOutboxItem::STATUS_SENDING,
                    "attempts": item.attempts + 1,
                    "confirmed_at": item.confirmed_at.unwrap_or(now),
                    "updated_at": now,
                })
                .await?
                == 0
            {
                continue;
            }
            let (status, reason, interrupted) =
                match submit_item(&item, &self.session_token, portal, config).await? {
                    Submission::UnresolvedTarget
                        if crate::actions::unresolved_upload_exhausted(
                            item.deadline_at,
                            item.attempts,
                        ) =>
                    {
                        (
                            PortalOutboxItem::STATUS_FAILED,
                            Some(ASSIGNMENT_TARGET_UNAVAILABLE),
                            false,
                        )
                    }
                    Submission::UnresolvedTarget | Submission::Deferred => {
                        (PortalOutboxItem::STATUS_QUEUED, None, false)
                    }
                    Submission::Expired => (
                        PortalOutboxItem::STATUS_EXPIRED,
                        Some("Tenggat waktu sudah lewat sebelum terkirim."),
                        false,
                    ),
                    Submission::Portal(Err(PortalError::SessionExpired)) => {
                        (PortalOutboxItem::STATUS_QUEUED, None, true)
                    }
                    Submission::Portal(Err(
                        PortalError::Connection | PortalError::InvalidResponse,
                    )) => (
                        PortalOutboxItem::STATUS_UNVERIFIED,
                        Some("Status pengiriman tidak dapat dipastikan."),
                        false,
                    ),
                    Submission::Portal(Err(_)) => (
                        PortalOutboxItem::STATUS_FAILED,
                        Some("Portal menolak pengiriman."),
                        false,
                    ),
                    Submission::Portal(Ok(outcome)) => match outcome {
                        UploadOutcome::Uploaded => (PortalOutboxItem::STATUS_SENT, None, false),
                        UploadOutcome::Unverified => (
                            PortalOutboxItem::STATUS_UNVERIFIED,
                            Some("Status pengiriman tidak dapat dipastikan."),
                            false,
                        ),
                        UploadOutcome::DeadlinePassed => (
                            PortalOutboxItem::STATUS_EXPIRED,
                            Some("Tenggat waktu sudah lewat."),
                            false,
                        ),
                        _ => (
                            PortalOutboxItem::STATUS_FAILED,
                            Some("Pengiriman tidak diterima portal."),
                            false,
                        ),
                    },
                    Submission::Invalid(reason) => {
                        (PortalOutboxItem::STATUS_FAILED, Some(reason), false)
                    }
                };
            if status == PortalOutboxItem::STATUS_QUEUED {
                db::table("portal_outbox_items")
                    .filter(PortalOutboxItem::id.eq(item.id))
                    .filter(PortalOutboxItem::status.eq(PortalOutboxItem::STATUS_SENDING))
                    .update(values! { "status": status, "updated_at": laravel::now().timestamp() })
                    .await?;
                deferred_count += 1;
                if interrupted {
                    break;
                }
            } else if settle(&item, PortalOutboxItem::STATUS_SENDING, status, reason).await? {
                if status == PortalOutboxItem::STATUS_SENT {
                    sent_count += 1;
                } else if status == PortalOutboxItem::STATUS_EXPIRED {
                    expired_count += 1;
                }
                if matches!(
                    status,
                    PortalOutboxItem::STATUS_SENT | PortalOutboxItem::STATUS_UNVERIFIED
                ) {
                    let store = SnapshotStore::new(config.sync.snapshot_retention);
                    let datasets: &[&str] = match item.action.as_str() {
                        PortalOutboxItem::ACTION_EXAM_UPLOAD => &["exams"],
                        _ => &["dashboard", "assignments", "class_detail", "meeting_detail"],
                    };
                    for dataset in datasets {
                        let _ = store.mark_stale(owner_hash, dataset).await;
                    }
                }
                notifications.push(item_notification(&item, status, reason));
            }
        }

        if !notifications.is_empty() {
            store_and_dispatch_notifications(owner_hash, &notifications).await?;
        }

        if expired_count > 0 || deferred_count > 0 || sent_count > 0 {
            record_broadcast(
                &format!("portal-session.{}", self.session_token),
                "outbox.flushed",
                json!({
                    "expired": expired_count,
                    "deferred": deferred_count,
                    "sent": sent_count,
                }),
            )
            .await?;
        }

        if self.follow_ups && deferred_count > 0 && self.attempt < Self::MAX_ATTEMPTS {
            let mut next = Self::with_attempt(
                self.session_token.clone(),
                true,
                self.attempt.saturating_add(1),
            );
            next.session_id.clone_from(&self.session_id);
            next.dispatch()
                .delay(SignedDuration::from_secs(Self::RETRY_DELAY_SECONDS))
                .await?;
        }

        Ok(())
    }
}

enum Submission {
    UnresolvedTarget,
    Portal(Result<UploadOutcome, PortalError>),
    Invalid(&'static str),
    Expired,
    Deferred,
}

const ASSIGNMENT_TARGET_UNAVAILABLE: &str = "Target unggahan tugas tidak dapat dipastikan.";

async fn submit_item(
    item: &PortalOutboxItem,
    token: &str,
    portal: &OutboxPortal,
    config: &PortalConfig,
) -> laravel::Result<Submission> {
    let payload = &item.payload;
    let service = &portal.submission;
    let deadline_passed = || {
        item.deadline_at
            .is_some_and(|deadline| deadline <= laravel::now().timestamp())
    };
    let id = |key: &str| payload_id(&payload[key]);
    let mut fields: Fields = payload["form_values"]
        .as_object()
        .map(|fields| {
            fields
                .iter()
                .filter_map(|(name, value)| {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        Value::Number(number) => number.to_string(),
                        Value::Bool(flag) => u8::from(*flag).to_string(),
                        _ => return None,
                    };
                    Some((name.clone(), text))
                })
                .collect()
        })
        .unwrap_or_default();

    if item.action == PortalOutboxItem::ACTION_ATTENDANCE {
        let target = if let (Some(course_id), Some(module_id)) = (id("courseid"), id("modulesid")) {
            AttendanceTarget {
                course_id,
                module_id,
                meeting_number: id("pertemuan"),
            }
        } else {
            let context = &payload["shortcut_context"];
            let (Some(class_id), Some(dosen_id), Some(course_id)) = (
                payload_id(&context["class_id"]),
                payload_id(&context["dosen_id"]),
                payload_id(&context["course_id"]),
            ) else {
                return Ok(Submission::Invalid(
                    "Target absensi tidak dapat dipastikan.",
                ));
            };
            match portal
                .datasets
                .resolve_attendance_target(token, &item.owner_hash, class_id, dosen_id, course_id)
                .await
            {
                Ok(Some(target)) => target,
                Ok(None) => return Ok(Submission::Deferred),
                Err(error) => return Ok(target_lookup_error(error)),
            }
        };
        fields.insert(
            "kode".into(),
            payload["kode"].as_str().unwrap_or_default().into(),
        );
        if deadline_passed() {
            return Ok(Submission::Expired);
        }
        let outcome = service
            .submit_attendance(token, target, fields)
            .await
            .map(|outcome| {
                if outcome.is_success() {
                    UploadOutcome::Uploaded
                } else {
                    UploadOutcome::Failed
                }
            });
        return Ok(Submission::Portal(outcome));
    }

    let target = match item.action.as_str() {
        PortalOutboxItem::ACTION_ASSIGNMENT_UPLOAD => {
            let Some(course_id) = id("courses_id") else {
                return Ok(Submission::Invalid(ASSIGNMENT_TARGET_UNAVAILABLE));
            };
            let target =
                if let (Some(discussion_id), Some(meeting_number)) = (id("id"), id("pertemuan")) {
                    AssignmentTarget {
                        course_id,
                        discussion_id,
                        meeting_number,
                    }
                } else if let Some(meeting_id) = id("meeting_id") {
                    let lookup = portal
                        .datasets
                        .resolve_assignment_target(token, &item.owner_hash, course_id, meeting_id)
                        .await;
                    if deadline_passed() {
                        return Ok(Submission::Expired);
                    }
                    match lookup {
                        Ok(AssignmentTargetLookup::Resolved(target)) => target,
                        Ok(AssignmentTargetLookup::WrongCourse) => {
                            return Ok(Submission::Invalid(ASSIGNMENT_TARGET_UNAVAILABLE));
                        }
                        Ok(AssignmentTargetLookup::Unresolved) => {
                            return Ok(Submission::UnresolvedTarget);
                        }
                        Err(error) => return Ok(target_lookup_error(error)),
                    }
                } else {
                    return Ok(Submission::Invalid(ASSIGNMENT_TARGET_UNAVAILABLE));
                };
            UploadTarget::Assignment(target)
        }
        PortalOutboxItem::ACTION_EXAM_UPLOAD => {
            let Some(exam_id) = id("id") else {
                return Ok(Submission::Invalid(
                    "Target unggahan ujian tidak dapat dipastikan.",
                ));
            };
            UploadTarget::Exam(exam_id)
        }
        _ => return Ok(Submission::Invalid("Jenis aksi tidak dikenal.")),
    };
    let Some(path) = item.file_path.as_deref().filter(|path| outbox_file(path)) else {
        return Ok(Submission::Invalid("File antrean tidak tersedia."));
    };
    let disk = crate::actions::attachment_disk()?;
    if !disk.exists(path).await? {
        return Ok(Submission::Invalid("File antrean tidak tersedia."));
    }
    let attachment = Attachment {
        filename: payload["file_name"]
            .as_str()
            .unwrap_or("submission")
            .to_owned(),
        mime_type: payload["mime_type"]
            .as_str()
            .unwrap_or("application/octet-stream")
            .to_owned(),
        bytes: disk.get(path).await?.to_vec(),
    };
    let locks =
        PortalUploadLocks::new(config.actions.upload_time_limit).covering(service.upload_window());
    let operation_id = laravel::str::random(40);
    let Some(lease) = locks
        .acquire(&item.owner_hash, target, &operation_id)
        .await?
    else {
        return Ok(Submission::Deferred);
    };
    if deadline_passed() {
        locks.release(&lease).await?;
        return Ok(Submission::Expired);
    }
    let outcome = match target {
        UploadTarget::Assignment(target) => {
            service
                .submit_assignment(token, target, attachment, fields, async |_| {})
                .await
        }
        UploadTarget::Exam(id) => {
            service
                .submit_exam(token, id, attachment, fields, async |_| {})
                .await
        }
    };
    locks.release(&lease).await?;
    Ok(Submission::Portal(outcome))
}

async fn queued_for_flush(owner_hash: &str) -> laravel::Result<Vec<PortalOutboxItem>> {
    PortalOutboxItem::query()
        .filter(PortalOutboxItem::for_owner(owner_hash))
        .filter(PortalOutboxItem::queued())
        .order_by(db::raw!("deadline_at IS NULL").asc())
        .order_by(PortalOutboxItem::deadline_at.asc())
        .order_by(PortalOutboxItem::id.asc())
        .get()
        .await
}

fn payload_id(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|id| *id > 0)
}

fn target_lookup_error(error: SnapshotError) -> Submission {
    match error {
        SnapshotError::Portal(PortalError::SessionExpired) => {
            Submission::Portal(Err(PortalError::SessionExpired))
        }
        _ => Submission::Deferred,
    }
}

fn outbox_file(path: &str) -> bool {
    let mut parts = Path::new(path).components();
    parts.next() == Some(Component::Normal("portal-outbox".as_ref()))
        && matches!(parts.next(), Some(Component::Normal(_)))
        && parts.all(|part| matches!(part, Component::Normal(_)))
}

async fn settle(
    item: &PortalOutboxItem,
    expected: &str,
    status: &str,
    reason: Option<&str>,
) -> laravel::Result<bool> {
    let now = laravel::now().timestamp();
    let updated = db::table("portal_outbox_items")
        .filter(PortalOutboxItem::id.eq(item.id))
        .filter(PortalOutboxItem::status.eq(expected))
        .update(values! {
            "status": status, "last_error": reason, "file_path": None::<String>,
            "credential_hash": None::<String>,
            "sent_at": (status == PortalOutboxItem::STATUS_SENT).then_some(now), "updated_at": now,
        })
        .await?
        > 0;
    if updated && let Some(path) = item.file_path.as_deref().filter(|path| outbox_file(path)) {
        let _ = crate::actions::attachment_disk()?.delete(path).await;
    }
    Ok(updated)
}

fn item_notification(
    item: &PortalOutboxItem,
    status: &str,
    reason: Option<&str>,
) -> NotificationPayload {
    let kind = format!("outbox_{status}");
    let subject = item.subject.as_deref().unwrap_or(&item.action);
    NotificationPayload {
        dataset: Some("outbox".into()),
        record_key: Some(format!("outbox:{}", item.id)),
        dedupe_key: format!("{kind}:{}", item.id),
        kind,
        title: if status == PortalOutboxItem::STATUS_SENT {
            format!("{subject} terkirim")
        } else {
            format!("Status pengiriman {subject}")
        },
        body: reason.map(str::to_owned),
        url: Some("/outbox".into()),
        urgency: if status == PortalOutboxItem::STATUS_SENT {
            Urgency::Info
        } else {
            Urgency::Critical
        },
    }
}

#[job(
    name = "wecic::jobs::FlushPortalOutboxJob",
    queue = "default",
    tries = 1,
    timeout = 600.seconds(),
    unique_for = 600.seconds()
)]
impl FlushPortalOutboxJob {
    fn unique_id(&self) -> String {
        if self.attempt == 1 {
            self.session_token.clone()
        } else {
            format!("{}:{}", self.session_token, self.attempt)
        }
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.outbox.enabled {
            return Ok(());
        }

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client.clone());

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || session.is_offline {
            return Ok(());
        }

        let offline = OfflineAccess::new(
            (*config).clone(),
            manager.clone(),
            laravel::config().app.key.as_deref(),
        );
        let owner_hash = offline.owner_for_username(&session.username);
        let portal = OutboxPortal::new(&config, client, manager);
        self.run_for_owner(&owner_hash, &config, &portal, None)
            .await?;
        if let Some(session_id) = self.session_id {
            let outbox = PortalOutbox::new(&config);
            let runtime = tokio::runtime::Handle::current();
            laravel::task::spawn_blocking(move || {
                runtime.block_on(async move {
                    outbox
                        .flush(
                            &portal.submission,
                            &owner_hash,
                            &self.session_token,
                            Some(&session_id),
                        )
                        .await
                        .map_err(|error| laravel::Error::new(500, error))
                })
            })
            .await??;
        }
        Ok(())
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        let _ = error;
        if self.follow_ups && self.attempt < Self::MAX_ATTEMPTS {
            let mut next =
                Self::with_attempt(self.session_token, true, self.attempt.saturating_add(1));
            next.session_id = self.session_id;
            next.dispatch()
                .delay(SignedDuration::from_secs(Self::RETRY_DELAY_SECONDS))
                .await?;
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use laravel::storage;
    use laravel::{Application, config::Env, model::create};
    use wiremock::matchers::{
        body_string_contains, method, path, query_param, query_param_is_missing,
    };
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
    async fn outbox_flush_prioritizes_deadlines_and_preserves_order_within_ties(
        _app: Application,
    ) -> laravel::Result<()> {
        let now = laravel::now().timestamp();
        let mut ids = Vec::new();
        for deadline in [None, Some(600), Some(60), Some(60), None] {
            let item = create!(PortalOutboxItem {
                owner_hash: "deadline-test",
                action: PortalOutboxItem::ACTION_ASSIGNMENT_UPLOAD,
                payload: json!({}),
                status: PortalOutboxItem::STATUS_QUEUED,
                deadline_at: deadline.map(|seconds| now + SignedDuration::from_secs(seconds)),
            })
            .await?;
            ids.push(item.id);
        }
        let order = queued_for_flush("deadline-test")
            .await?
            .into_iter()
            .map(|item| item.id)
            .collect::<Vec<_>>();
        assert_eq!(order, [ids[2], ids[3], ids[1], ids[0], ids[4]]);
        Ok(())
    }

    #[laravel::test(app = app)]
    async fn background_outbox_submits_confirmed_and_matching_items_only(
        _app: Application,
    ) -> laravel::Result<()> {
        check_background_outbox(false, None).await
    }

    #[laravel::test(app = app)]
    async fn background_outbox_resolves_offline_shortcuts_before_sending(
        _app: Application,
    ) -> laravel::Result<()> {
        check_background_outbox(true, None).await
    }

    #[laravel::test(app = app)]
    async fn background_outbox_expires_an_upload_if_lookup_runs_past_its_deadline(
        app: Application,
    ) -> laravel::Result<()> {
        app.freeze_second();
        check_background_outbox(true, Some(app)).await
    }

    async fn check_background_outbox(
        resolve_targets: bool,
        expire_upload: Option<Application>,
    ) -> laravel::Result<()> {
        let disk = storage::fake("local")?;
        let server = MockServer::start().await;
        let base = server.uri();
        let config = PortalConfig::from_env(&Env::from_iter([
            ("CAMPUS_BASE_URL", base.as_str()),
            ("CAMPUS_REQUEST_DELAY", "0"),
            ("PORTAL_OWNER_KEY", "outbox-fixture-key"),
        ]));
        Mock::given(method("GET")).and(path("/portal/mahasiswa/")).and(query_param_is_missing("mod"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<form method="post" action="?mod=loginact"><input name="txt_username"><input name="txt_password" type="password"></form>"#,
            )).expect(1).mount(&server).await;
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
        Mock::given(method("GET"))
            .and(query_param("mod", "logout"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/portal/sipandai/controllers/logout.php"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(query_param("act", "discussabsen"))
            .and(query_param("id", "13"))
            .and(query_param("courses_id", "7"))
            .and(body_string_contains("qrcode=123456"))
            .respond_with(ResponseTemplate::new(200).set_body_string("Absensi berhasil"))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("act", "send"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<p>Tugas</p>"))
            .expect(if expire_upload.is_some() { 0 } else { 1 })
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(query_param("act", "sent"))
            .and(body_string_contains("%PDF-fixture"))
            .respond_with(ResponseTemplate::new(200).set_body_string("Upload berhasil"))
            .expect(if expire_upload.is_some() { 0 } else { 1 })
            .mount(&server)
            .await;
        if resolve_targets {
            let local = jiff::ZonedDateTime::new(
                laravel::now().timestamp(),
                jiff::tz::TimeZone::fixed(jiff::tz::Offset::constant(7)),
            );
            let months = [
                "Januari",
                "Februari",
                "Maret",
                "April",
                "Mei",
                "Juni",
                "Juli",
                "Agustus",
                "September",
                "Oktober",
                "November",
                "Desember",
            ];
            let date = format!(
                "Hari, {} {} {}",
                local.day(),
                months[local.month() as usize - 1],
                local.year()
            );
            Mock::given(method("GET"))
                .and(query_param("act", "download"))
                .and(query_param("course_id", "7"))
                .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                    r#"<div class="card"><div class="header"><h5>Materi Perkuliahan</h5></div>
                    <table><tr><td><h6>Pertemuan 3</h6>Senin, 2 Januari 2000
                    <a href="?act=discuss&amp;id=12&amp;courses_id=7">Join Pertemuan 3</a></td></tr>
                    <tr><td><h6>Pertemuan 4</h6>{date}
                    <a href="?act=discuss&amp;id=13&amp;courses_id=7">Join Pertemuan 4</a></td></tr></table></div>"#,
                )))
                .mount(&server).await;
            let clock = expire_upload.clone();
            Mock::given(method("GET"))
                .and(query_param("act", "discuss"))
                .and(query_param("id", "17"))
                .respond_with(move |_: &wiremock::Request| {
                    if let Some(app) = &clock {
                        app.travel(2.seconds());
                    }
                    ResponseTemplate::new(200).set_body_string(
                    r#"<div class="card"><div class="header"><h5 class="title"><a href="?act=download&amp;id=19&amp;dosen_id=8&amp;course_id=7">Pertemuan 4</a></h5></div>
                    <div class="content"><table><tr><td>Upload Tugas</td><td>:</td><td>
                    <a href="?act=send&amp;courses_id=7&amp;id=13&amp;pertemuan=4">Upload</a>
                    </td></tr></table></div></div>"#,
                    )
                })
                .expect(1).mount(&server).await;
        }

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
        let attendance = if resolve_targets {
            json!({"shortcut_context": {"class_id": 19, "dosen_id": 8, "course_id": 7}, "kode": "123456"})
        } else {
            json!({"courseid": 7, "modulesid": 13, "pertemuan": 4, "kode": "123456"})
        };
        let now = laravel::now().timestamp();
        let mut ids = Vec::new();
        for (confirmed, password) in [
            (true, None),
            (false, Some("test-password")),
            (false, Some("wrong-password")),
        ] {
            let hash = match password {
                Some(password) => Some(hash::make(password).await?),
                None => None,
            };
            let item = create!(PortalOutboxItem {
                owner_hash: &owner,
                action: PortalOutboxItem::ACTION_ATTENDANCE,
                payload: attendance.clone(),
                status: PortalOutboxItem::STATUS_QUEUED,
                confirmed_at: confirmed.then_some(now),
                credential_hash: hash,
            })
            .await?;
            ids.push(item.id);
        }
        let file_path = "portal-outbox/assignment.pdf";
        disk.put(file_path, b"%PDF-fixture".as_slice()).await?;
        let assignment = if resolve_targets {
            json!({"courses_id": 7, "meeting_id": 17, "file_name": "assignment.pdf", "mime_type": "application/pdf"})
        } else {
            json!({"courses_id": 7, "id": 13, "pertemuan": 4, "file_name": "assignment.pdf", "mime_type": "application/pdf"})
        };
        let upload = create!(PortalOutboxItem {
            owner_hash: &owner,
            action: PortalOutboxItem::ACTION_ASSIGNMENT_UPLOAD,
            payload: assignment,
            status: PortalOutboxItem::STATUS_QUEUED,
            confirmed_at: Some(now),
            file_path: Some(file_path.to_owned()),
            deadline_at: expire_upload
                .as_ref()
                .map(|_| now + SignedDuration::from_secs(1)),
        })
        .await?;

        let missing = if resolve_targets {
            let path = "portal-outbox/still-queued.pdf";
            disk.put(path, b"%PDF-retained".as_slice()).await?;
            let queued = create!(PortalOutboxItem {
                owner_hash: &owner,
                action: PortalOutboxItem::ACTION_ASSIGNMENT_UPLOAD,
                payload: json!({"courses_id": 7, "meeting_id": 18}),
                status: PortalOutboxItem::STATUS_QUEUED,
                confirmed_at: Some(now),
                file_path: Some(path.to_owned()),
            })
            .await?;
            Some((queued.id, path))
        } else {
            None
        };
        let no_target = if resolve_targets {
            Mock::given(method("GET"))
                .and(query_param("act", "discuss"))
                .and(query_param("id", "20"))
                .respond_with(ResponseTemplate::new(200).set_body_string(" "))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(query_param("act", "discuss"))
                .and(query_param("id", "21"))
                .respond_with(ResponseTemplate::new(503))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(query_param("act", "discuss"))
                .and(query_param("id", "23"))
                .respond_with(ResponseTemplate::new(200).set_body_string(" "))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                    .and(query_param("act", "discuss"))
                    .and(query_param("id", "22"))
                    .respond_with(ResponseTemplate::new(200).set_body_string(
                        r#"<div class="card"><div class="content"><table><tr><td>Upload Tugas</td><td>:</td><td>
                        <a href="?act=send&amp;courses_id=99&amp;id=22&amp;pertemuan=4">Upload</a>
                        </td></tr></table></div></div>"#,
                    ))
                    .expect(1)
                    .mount(&server)
                    .await;
            let mut items = Vec::new();
            for (meeting_id, attempts, path, status) in [
                (
                    20,
                    0,
                    "portal-outbox/no-target.pdf",
                    PortalOutboxItem::STATUS_QUEUED,
                ),
                (
                    21,
                    4,
                    "portal-outbox/final-lookup.pdf",
                    PortalOutboxItem::STATUS_QUEUED,
                ),
                (
                    22,
                    0,
                    "portal-outbox/wrong-course.pdf",
                    PortalOutboxItem::STATUS_FAILED,
                ),
                (
                    23,
                    4,
                    "portal-outbox/exhausted-target.pdf",
                    PortalOutboxItem::STATUS_FAILED,
                ),
            ] {
                disk.put(path, b"%PDF-unsent".as_slice()).await?;
                let item = create!(PortalOutboxItem {
                    owner_hash: &owner,
                    action: PortalOutboxItem::ACTION_ASSIGNMENT_UPLOAD,
                    payload: json!({"courses_id": 7, "meeting_id": meeting_id}),
                    status: PortalOutboxItem::STATUS_QUEUED,
                    confirmed_at: Some(now),
                    file_path: Some(path.to_owned()),
                    attempts: attempts,
                })
                .await?;
                items.push((item.id, path, attempts + 1, status));
            }
            items
        } else {
            Vec::new()
        };

        SendPortalOutboxJob::new(account.id)
            .send(&config, client)
            .await?;

        for id in [ids[0], ids[1]] {
            let sent = PortalOutboxItem::find(id).await?.unwrap();
            assert_eq!(sent.status, PortalOutboxItem::STATUS_SENT);
            assert_eq!(sent.attempts, 1);
            assert!(sent.confirmed_at.is_some());
            assert!(sent.sent_at.is_some());
            assert!(sent.file_path.is_none());
        }
        let upload = PortalOutboxItem::find(upload.id).await?.unwrap();
        assert_eq!(upload.attempts, 1);
        if expire_upload.is_some() {
            assert_eq!(upload.status, PortalOutboxItem::STATUS_EXPIRED);
            assert!(upload.sent_at.is_none());
        } else {
            assert_eq!(upload.status, PortalOutboxItem::STATUS_SENT);
            assert!(upload.sent_at.is_some());
        }
        assert!(upload.confirmed_at.is_some());
        assert!(upload.file_path.is_none());
        let refused = PortalOutboxItem::find(ids[2]).await?.unwrap();
        assert_eq!(refused.status, PortalOutboxItem::STATUS_FAILED);
        assert_eq!(refused.attempts, 0);
        assert!(!disk.exists(file_path).await?);
        if let Some((id, path)) = missing {
            let queued = PortalOutboxItem::find(id).await?.unwrap();
            assert_eq!(queued.status, PortalOutboxItem::STATUS_QUEUED);
            assert_eq!(queued.file_path.as_deref(), Some(path));
            assert!(disk.exists(path).await?);
        }
        for (id, path, attempts, status) in no_target {
            let item = PortalOutboxItem::find(id).await?.unwrap();
            assert_eq!(item.status, status);
            assert_eq!(item.attempts, attempts);
            if status == PortalOutboxItem::STATUS_QUEUED {
                assert_eq!(item.file_path.as_deref(), Some(path));
                assert!(disk.exists(path).await?);
            } else {
                assert_eq!(
                    item.last_error.as_deref(),
                    Some(ASSIGNMENT_TARGET_UNAVAILABLE)
                );
                assert!(item.file_path.is_none());
                assert!(!disk.exists(path).await?);
            }
        }
        Ok(())
    }
}
