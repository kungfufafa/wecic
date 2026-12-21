use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};

use laravel::cache;
use laravel::time::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::portal::PortalConfig;
use crate::models::{PortalArchiveVersion, PortalNotification, PortalPushToken};
use crate::notifications::{
    ActionCenter, NotificationPayload, Snapshot, SnapshotStatus, Snapshots, Urgency, action_center,
};

/// Operation state persisted in cache for long-running portal uploads & actions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationState {
    pub operation_id: String,
    pub owner_hash: String,
    pub kind: String,
    pub status: String,
    pub phase: String,
    pub message: String,
    #[serde(default)]
    pub extra: BTreeMap<String, Value>,
    pub updated_at: Timestamp,
}

impl OperationState {
    pub const STATUS_PENDING: &'static str = "pending";
    pub const STATUS_RUNNING: &'static str = "running";
    pub const STATUS_COMPLETED: &'static str = "completed";
    pub const STATUS_FAILED: &'static str = "failed";
    pub const STATUS_UNVERIFIED: &'static str = "unverified";

    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(
            self.status.as_str(),
            Self::STATUS_COMPLETED | Self::STATUS_FAILED | Self::STATUS_UNVERIFIED
        )
    }

    #[must_use]
    pub fn cache_key(operation_id: &str) -> String {
        format!("portal_operation:{operation_id}")
    }
}

/// Persists an operation state update in cache using the configured ledger TTL.
#[allow(clippy::too_many_arguments)]
pub async fn record_operation_state(
    config: &PortalConfig,
    operation_id: &str,
    owner_hash: &str,
    kind: &str,
    status: &str,
    phase: &str,
    message: impl Into<String>,
    extra: BTreeMap<String, Value>,
) -> laravel::Result<OperationState> {
    let state = OperationState {
        operation_id: operation_id.to_owned(),
        owner_hash: owner_hash.to_owned(),
        kind: kind.to_owned(),
        status: status.to_owned(),
        phase: phase.to_owned(),
        message: message.into(),
        extra,
        updated_at: laravel::now().timestamp(),
    };

    let ttl = SignedDuration::from_secs(
        i64::try_from(config.actions.ledger_ttl.max(60)).unwrap_or(86_400),
    );
    cache::put(&OperationState::cache_key(operation_id), &state, ttl).await?;
    Ok(state)
}

/// Reads an operation's persisted state from cache.
pub async fn get_operation_state(operation_id: &str) -> laravel::Result<Option<OperationState>> {
    cache::get(&OperationState::cache_key(operation_id)).await
}

/// Broadcast event envelope recorded for channel listeners / tests while the
/// dedicated broadcast module (`events/`) is ported in parallel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordedBroadcast {
    pub channel: String,
    pub event: String,
    pub payload: Value,
    pub recorded_at: Timestamp,
}

#[must_use]
pub fn broadcast_log_key(channel: &str) -> String {
    format!("portal_broadcasts:{channel}")
}

/// Appends a broadcast event to the channel's cache log (bounded to last 50 events).
pub async fn record_broadcast(channel: &str, event: &str, payload: Value) -> laravel::Result<()> {
    let key = broadcast_log_key(channel);
    let mut events: Vec<RecordedBroadcast> = cache::get(&key).await?.unwrap_or_default();
    events.push(RecordedBroadcast {
        channel: channel.to_owned(),
        event: event.to_owned(),
        payload,
        recorded_at: laravel::now().timestamp(),
    });
    if events.len() > 50 {
        let drop_count = events.len() - 50;
        events.drain(0..drop_count);
    }
    cache::put(&key, &events, SignedDuration::from_secs(3600)).await?;
    Ok(())
}

/// Reads recorded broadcast events for a channel.
pub async fn recorded_broadcasts(channel: &str) -> laravel::Result<Vec<RecordedBroadcast>> {
    Ok(cache::get(&broadcast_log_key(channel))
        .await?
        .unwrap_or_default())
}

/// Deterministic owner hash derived from a portal username and optional archive owner key.
#[must_use]
pub fn owner_hash_for_username(username: &str, config: &PortalConfig) -> String {
    let normalized = username.trim().to_ascii_lowercase();
    let mut hasher = Sha256::new();
    if let Some(key) = config
        .archive
        .owner_key
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        hasher.update(key.as_bytes());
        hasher.update(b":");
    }
    hasher.update(normalized.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("student_{}", &digest[..16])
}

/// Canonical parameter hash matching PHP's deterministic sorted JSON hashing.
#[must_use]
pub fn params_hash(params: &BTreeMap<String, Value>) -> String {
    let encoded = serde_json::to_string(params).unwrap_or_else(|_| "{}".to_owned());
    let digest = Sha256::digest(encoded.as_bytes());
    hex::encode(digest)
}

/// Deterministic unique-key digest helper.
#[must_use]
pub fn stable_hash(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

/// Persists notifications for `owner_hash`, deduplicating by `dedupe_key`,
/// and dispatches [`crate::jobs::SendPortalPushNotificationsJob`] when new notifications
/// were stored and the owner has push tokens.
pub async fn store_and_dispatch_notifications(
    owner_hash: &str,
    payloads: &[NotificationPayload],
) -> laravel::Result<Vec<i64>> {
    if payloads.is_empty() {
        return Ok(Vec::new());
    }

    let mut created_ids = Vec::new();
    for payload in payloads {
        let exists = PortalNotification::query()
            .filter(PortalNotification::for_owner(owner_hash))
            .filter(PortalNotification::dedupe_key.eq(&payload.dedupe_key))
            .exists()
            .await?;
        if exists {
            continue;
        }

        let urgency = match payload.urgency {
            Urgency::Critical => "critical",
            Urgency::Warning => "warning",
            Urgency::Info => "info",
        };
        let mut builder = PortalNotification::create()
            .owner_hash(owner_hash)
            .r#type(&payload.kind)
            .dedupe_key(&payload.dedupe_key)
            .title(&payload.title)
            .urgency(urgency)
            .created_at(laravel::now().timestamp());
        if let Some(dataset) = payload.dataset.as_deref() {
            builder = builder.dataset(dataset);
        }
        if let Some(record_key) = payload.record_key.as_deref() {
            builder = builder.record_key(record_key);
        }
        if let Some(body) = payload.body.as_deref() {
            builder = builder.body(body);
        }
        if let Some(url) = payload.url.as_deref() {
            builder = builder.url(url);
        }
        let created = builder.await?;
        created_ids.push(created.id);
    }

    if !created_ids.is_empty() {
        let has_tokens = PortalPushToken::query()
            .filter(PortalPushToken::for_owner(owner_hash))
            .exists()
            .await?;
        if has_tokens {
            crate::jobs::SendPortalPushNotificationsJob::new(
                owner_hash.to_owned(),
                created_ids.clone(),
            )
            .dispatch()
            .await?;
        }
    }

    Ok(created_ids)
}

/// Loads the latest trusted archive payload for an owner and dataset.
pub async fn latest_trusted_archive_snapshot(
    owner_hash: &str,
    dataset: &str,
) -> laravel::Result<Option<Snapshot>> {
    let version = PortalArchiveVersion::query()
        .filter(PortalArchiveVersion::for_owner(owner_hash))
        .filter(PortalArchiveVersion::dataset.eq(dataset))
        .filter(PortalArchiveVersion::trusted())
        .order_by(PortalArchiveVersion::last_seen_at.desc())
        .order_by(PortalArchiveVersion::id.desc())
        .first()
        .await?;

    let Some(version) = version else {
        return Ok(None);
    };

    let data = version.payload.into_inner();
    let synced_at = version
        .last_seen_at
        .or(version.trusted_at)
        .or(version.created_at)
        .map(|ts| ts.to_string());

    Ok(Some(Snapshot {
        data: Some(data),
        status: SnapshotStatus::Synced,
        synced_at,
    }))
}

/// Builds an [`ActionCenter`] from the owner's latest trusted archive snapshots.
pub async fn archived_action_center(
    owner_hash: &str,
    config: &PortalConfig,
) -> laravel::Result<ActionCenter> {
    let mut snapshots = Snapshots::new();
    for source in ["assignments", "exams", "announcements", "dashboard"] {
        if let Some(snapshot) = latest_trusted_archive_snapshot(owner_hash, source).await? {
            snapshots.insert(source.to_owned(), snapshot);
        }
    }

    Ok(action_center(
        &snapshots,
        &laravel::now(),
        config.demo,
        &config.login_url,
    ))
}

/// Schedules an after-response task using `laravel::task::background`, mirroring
/// Laravel's `Job::dispatchAfterResponse(...)`.
pub fn dispatch_after_response<F>(future: F) -> laravel::Result<()>
where
    F: Future<Output = laravel::Result<()>> + Send + 'static,
{
    laravel::task::background(future)
}

/// Resolves the storage root for temporary portal upload files (`portal-uploads`).
#[must_use]
pub fn portal_uploads_dir() -> PathBuf {
    std::env::var("PORTAL_UPLOADS_DIR")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage/app/private/portal-uploads"))
}

/// Removes a stored temporary upload file if it exists.
pub fn delete_stored_file(path: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Restores and releases a cache lock if both key and owner are provided.
pub async fn release_target_lock(key: Option<&str>, owner: Option<&str>) {
    let (Some(key), Some(owner)) = (
        key.filter(|k| !k.is_empty()),
        owner.filter(|o| !o.is_empty()),
    ) else {
        return;
    };

    if let Ok(lock) = cache::restore_lock(key, owner) {
        let _ = lock.release().await;
    }
}

/// Records an upload or sync status summary helper for tests & listeners.
#[must_use]
pub fn status_payload(status: &str, message: &str) -> Value {
    json!({
        "status": status,
        "message": message,
    })
}
