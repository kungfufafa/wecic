use std::{future::Future, time::Duration};

use jiff::Timestamp;
use laravel::cache;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    config::portal::PortalConfig,
    notifications::{Baseline, SnapshotChanges, snapshot_changes},
    portal::PortalError,
};

use super::{
    DataArchive, DatasetAccess, DatasetBuilder, DatasetKey, Result, Snapshot, SnapshotError,
    SnapshotSource, SnapshotStatus, SnapshotStore,
};

#[derive(Debug, Serialize)]
pub struct DatasetRead {
    pub data: Option<Value>,
    pub meta: Value,
}

pub struct SyncOutcome {
    pub read: DatasetRead,
    pub changes: Option<SnapshotChanges>,
}

#[derive(Clone)]
pub struct RefreshRequest {
    pub access: DatasetAccess,
    pub key: DatasetKey,
}

pub struct DatasetRepository<B> {
    builder: B,
    config: PortalConfig,
    pub snapshots: SnapshotStore,
    pub archive: DataArchive,
}

impl<B: DatasetBuilder> DatasetRepository<B> {
    pub fn new(config: PortalConfig, builder: B) -> Self {
        Self {
            snapshots: SnapshotStore::new(config.sync.snapshot_retention),
            archive: DataArchive::new(config.clone()),
            builder,
            config,
        }
    }

    pub async fn read(
        &self,
        access: &DatasetAccess,
        key: &DatasetKey,
        force_fresh: bool,
    ) -> Result<DatasetRead> {
        let existing = self.snapshot_or_archive(access, key).await?;
        if access.is_offline() {
            return existing
                .map(|snapshot| result(snapshot, "offline", force_fresh))
                .ok_or(SnapshotError::Offline);
        }
        let stale_marker = self
            .snapshots
            .stale_marker(access.owner(), &key.dataset)
            .await?;
        let invalidated = match (&existing, stale_marker) {
            (Some(snapshot), Some(at)) => snapshot.synced_at <= at,
            _ => false,
        };
        let page_cache_stale = existing.is_none()
            && stale_marker.is_some_and(|at| {
                let max_ttl = self
                    .config
                    .cache
                    .resources
                    .values()
                    .copied()
                    .fold(self.config.cache.default_ttl, u64::max);
                max_ttl > 0 && age(at) <= max_ttl
            });
        let crawl = super::builder::is_crawl(key);
        if let Some(snapshot) = &existing
            && ((!force_fresh && (!invalidated || crawl))
                || (force_fresh && !invalidated && self.in_force_cooldown(snapshot)))
        {
            return self
                .cached_result(access, key, snapshot.clone(), force_fresh)
                .await;
        }
        let bypass_cache = force_fresh || invalidated || page_cache_stale;
        match self
            .refresh(access, key, bypass_cache, force_fresh, existing.is_none())
            .await
        {
            Ok(outcome) => Ok(outcome.read),
            Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => Err(error),
            Err(error) => {
                if let Some(snapshot) = self.snapshots.get(access.owner(), key).await?.or(existing)
                {
                    Ok(result(
                        snapshot,
                        if matches!(error, SnapshotError::Busy) {
                            "syncing"
                        } else {
                            "failed"
                        },
                        force_fresh,
                    ))
                } else {
                    Err(error)
                }
            }
        }
    }

    pub async fn peek(&self, access: &DatasetAccess, key: &DatasetKey) -> Result<DatasetRead> {
        let Some(snapshot) = self.snapshot_or_archive(access, key).await? else {
            let failed = cache::has(&build_failed_key(access, key)).await?;
            return Ok(DatasetRead {
                data: None,
                meta: json!({"data_origin": null, "synced_at": null,
                "status": if access.is_offline() { "offline" } else if failed { "failed" } else { "pending" }}),
            });
        };
        if access.is_offline() {
            return Ok(result(snapshot, "offline", false));
        }
        self.cached_result(access, key, snapshot, false).await
    }

    pub async fn queue_refresh<F, Fut>(
        &self,
        access: &DatasetAccess,
        key: &DatasetKey,
        dispatch: F,
    ) -> Result<bool>
    where
        F: FnOnce(RefreshRequest) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        if access.is_offline() || cache::has(&build_failed_key(access, key)).await? {
            return Ok(false);
        }
        let snapshot = self.snapshot_or_archive(access, key).await?;
        if let Some(snapshot) = &snapshot
            && (!self.is_stale(access, key, snapshot).await?
                || self.failing(snapshot)
                || self.syncing(snapshot))
        {
            return Ok(false);
        }
        let queued = queued_key(access, key);
        if !cache::add(
            &queued,
            true,
            Duration::from_secs(self.config.sync.lock_ttl.max(1)),
        )
        .await?
        {
            return Ok(false);
        }
        let started = laravel::now().timestamp();
        self.snapshots
            .update(access.owner(), key, |snapshot| {
                snapshot.status = SnapshotStatus::Syncing;
                snapshot.syncing_since = Some(started);
            })
            .await?;
        if let Err(error) = dispatch(RefreshRequest {
            access: access.clone(),
            key: key.clone(),
        })
        .await
        {
            cache::forget(&queued).await?;
            if let Some(previous) = snapshot {
                self.snapshots
                    .update(access.owner(), key, |snapshot| {
                        if snapshot.status == SnapshotStatus::Syncing
                            && snapshot.syncing_since == Some(started)
                        {
                            *snapshot = previous;
                        }
                    })
                    .await?;
            }
            return Err(error);
        }
        Ok(true)
    }

    pub async fn run_refresh(&self, request: RefreshRequest) -> Result<SyncOutcome> {
        let outcome = self.sync(&request.access, &request.key).await;
        cache::forget(&queued_key(&request.access, &request.key)).await?;
        outcome
    }

    pub async fn sync(&self, access: &DatasetAccess, key: &DatasetKey) -> Result<SyncOutcome> {
        self.refresh(access, key, true, true, false).await
    }

    async fn refresh(
        &self,
        access: &DatasetAccess,
        key: &DatasetKey,
        bypass_cache: bool,
        requested_fresh: bool,
        only_if_missing: bool,
    ) -> Result<SyncOutcome> {
        if access.is_offline() {
            return Err(SnapshotError::Offline);
        }
        let owner = access.owner();
        let lock = cache::lock(
            &format!("{}:sync", SnapshotStore::key(owner, key)),
            Duration::from_secs(self.config.sync.lock_ttl.max(1)),
        )?;
        if only_if_missing && self.config.sync.lock_wait > 0 {
            if let Err(error) = lock
                .block(Duration::from_secs(self.config.sync.lock_wait))
                .await
            {
                return Err(if error.is::<cache::LockTimeout>() {
                    SnapshotError::Busy
                } else {
                    error.into()
                });
            }
        } else if !lock.acquire().await? {
            return Err(SnapshotError::Busy);
        }
        let outcome = async {
            let before = self.snapshots.get(owner, key).await?;
            if only_if_missing
                && let Some(snapshot) = &before
                && snapshot.source != SnapshotSource::MycicArchive
            {
                return Ok(SyncOutcome {
                    read: result(snapshot.clone(), "synced", requested_fresh),
                    changes: None,
                });
            }
            let started = laravel::now().timestamp();
            let build = self
                .builder
                .build(
                    &access.token,
                    owner,
                    key,
                    before.as_ref().map(|snapshot| &snapshot.data),
                    bypass_cache,
                )
                .await;
            let mut data = match build {
                Ok(data) => data,
                Err(error) => {
                    if before.is_some() {
                        self.snapshots
                            .update(owner, key, |snapshot| {
                                snapshot.status = SnapshotStatus::Failed;
                                snapshot.failed_at = Some(laravel::now().timestamp());
                                snapshot.error = Some("sync_failed".into());
                            })
                            .await?;
                    } else {
                        cache::put(
                            &build_failed_key(access, key),
                            true,
                            Duration::from_secs(self.config.sync.build_failure_backoff.max(1)),
                        )
                        .await?;
                    }
                    return Err(error);
                }
            };
            let info = data
                .as_object_mut()
                .and_then(|data| data.remove("_sync"))
                .unwrap_or(Value::Null);
            let origin = if info["data_origin"] == "server_cache" {
                "server_cache"
            } else {
                "upstream"
            };
            let mut observed = info["synced_at"]
                .as_str()
                .and_then(|date| date.parse::<Timestamp>().ok())
                .unwrap_or(started);
            if let Some(marker) = self.snapshots.stale_marker(owner, &key.dataset).await?
                && observed <= marker
            {
                observed = marker
                    .checked_add(jiff::SignedDuration::from_nanos(1))
                    .unwrap_or(observed);
            }
            let recorded = if key.dataset == "meeting_detail"
                && data["assignment_info"]["status"] == "unresolved"
            {
                None
            } else {
                self.archive
                    .record(owner, key, data.clone(), observed)
                    .await
                    .ok()
            };
            let integrity = recorded
                .as_ref()
                .and_then(|record| record.integrity.clone());
            if let Some(record) = recorded {
                data = record.data;
            }
            let mut snapshot = Snapshot::new(data, observed, SnapshotSource::CampusPortal);
            snapshot.integrity = integrity;
            self.snapshots.put(owner, key, &snapshot).await?;
            cache::forget(&build_failed_key(access, key)).await?;
            let mut read = result(snapshot, "synced", requested_fresh);
            read.meta["data_origin"] = json!(origin);
            let changes = if read.meta["integrity"].is_null()
                && self
                    .config
                    .datasets
                    .get(&key.dataset)
                    .is_some_and(|dataset| !dataset.notify.is_empty())
            {
                let baseline_key = format!("{}:baseline", SnapshotStore::key(owner, key));
                let previous: Baseline = cache::get(&baseline_key).await?.unwrap_or_default();
                let changes = snapshot_changes(
                    &self.config,
                    &key.dataset,
                    read.data.as_ref().unwrap_or(&Value::Null),
                    &previous,
                    &[],
                    laravel::now().timestamp(),
                );
                cache::put(
                    &baseline_key,
                    &changes.baseline,
                    Duration::from_secs(self.config.notifications.baseline_retention),
                )
                .await?;
                Some(changes)
            } else {
                None
            };
            Ok(SyncOutcome { read, changes })
        }
        .await;
        let released = lock.release().await;
        let outcome = outcome?;
        released?;
        Ok(outcome)
    }

    pub async fn invalidate(&self, access: &DatasetAccess, datasets: &[&str]) -> Result<()> {
        for dataset in datasets {
            self.snapshots.mark_stale(access.owner(), dataset).await?;
        }
        Ok(())
    }

    /// Optimistically patches the cached today-attendance crawl snapshot so
    /// subsequent reads reflect a just-recorded attendance immediately while
    /// leaving `synced_at` untouched so background reconciliation still runs.
    pub async fn patch_attendance(
        &self,
        access: &DatasetAccess,
        course_id: u64,
        module_id: u64,
        time: &str,
        overwrite_time: bool,
    ) -> Result<bool> {
        let key = DatasetKey::new(
            "dashboard",
            json!({"section": "attendance"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        let mut patched = false;
        self.snapshots
            .update(access.owner(), &key, |snapshot| {
                let Some(classes) = snapshot.data["classes"].as_array_mut() else {
                    return;
                };
                for item in classes.iter_mut() {
                    let matches_course = json_u64(&item["courses_id"]) == Some(course_id)
                        || json_u64(&item["attendance_payload"]["courseid"]) == Some(course_id)
                        || json_u64(&item["assignment_payload"]["courses_id"]) == Some(course_id);
                    let matches_meeting = json_u64(&item["meeting_id"]) == Some(module_id)
                        || json_u64(&item["attendance_payload"]["modulesid"]) == Some(module_id);
                    if !matches_course || !matches_meeting {
                        continue;
                    }
                    if !item["attendance_info"].is_object() {
                        item["attendance_info"] = json!({});
                    }
                    if let Some(info) = item["attendance_info"].as_object_mut() {
                        info.insert("status".into(), json!("present"));
                        let empty_time = info
                            .get("time")
                            .and_then(Value::as_str)
                            .is_none_or(|value| value.trim().is_empty());
                        if overwrite_time || empty_time {
                            info.insert("time".into(), json!(time));
                        }
                    }
                    if let Some(status) = item
                        .get_mut("attendance_status")
                        .and_then(Value::as_object_mut)
                    {
                        status.insert("already_marked".into(), json!(true));
                        status.insert("status".into(), json!("present"));
                        status.insert("label".into(), json!("Hadir"));
                        let empty_time = status
                            .get("time")
                            .and_then(Value::as_str)
                            .is_none_or(|value| value.trim().is_empty());
                        if overwrite_time || empty_time {
                            status.insert("time".into(), json!(time));
                        }
                    }
                    patched = true;
                }
            })
            .await?;
        Ok(patched)
    }

    /// Optimistically removes a newly uploaded assignment from the cached
    /// pending-assignments crawl snapshot while preserving `synced_at` so a
    /// background refresh still reconciles with the campus portal.
    pub async fn patch_assignment_uploaded(
        &self,
        access: &DatasetAccess,
        course_id: u64,
        discussion_id: u64,
        meeting_number: u64,
    ) -> Result<bool> {
        let key = DatasetKey::unparameterized("assignments");
        let mut patched = false;
        self.snapshots
            .update(access.owner(), &key, |snapshot| {
                let Some(items) = snapshot.data["assignments"].as_array_mut() else {
                    return;
                };
                let before = items.len();
                items.retain(|item| {
                    let item_course = json_u64(&item["courses_id"])
                        .or_else(|| json_u64(&item["assignment_payload"]["courses_id"]))
                        .or_else(|| {
                            item["meeting_url"]
                                .as_str()
                                .and_then(|url| query_u64(url, "courses_id"))
                        });
                    if item_course != Some(course_id) {
                        return true;
                    }
                    let same_discussion = json_u64(&item["meeting_id"]) == Some(discussion_id)
                        || json_u64(&item["assignment_payload"]["id"]) == Some(discussion_id);
                    let same_meeting_number = json_u64(&item["meeting_number"])
                        == Some(meeting_number)
                        || json_u64(&item["assignment_payload"]["pertemuan"])
                            == Some(meeting_number);
                    !(same_discussion || same_meeting_number)
                });
                patched = items.len() != before;
            })
            .await?;
        Ok(patched)
    }

    async fn snapshot_or_archive(
        &self,
        access: &DatasetAccess,
        key: &DatasetKey,
    ) -> Result<Option<Snapshot>> {
        if let Some(snapshot) = self.snapshots.get(access.owner(), key).await? {
            return Ok(Some(snapshot));
        }
        let Some(restored) = self
            .archive
            .restore(access.owner(), key)
            .await
            .unwrap_or_default()
        else {
            return Ok(None);
        };
        let mut snapshot = Snapshot::new(
            restored.data,
            restored.seen_at,
            SnapshotSource::MycicArchive,
        );
        snapshot.integrity = restored.integrity;
        self.snapshots.put(access.owner(), key, &snapshot).await?;
        Ok(Some(snapshot))
    }

    async fn cached_result(
        &self,
        access: &DatasetAccess,
        key: &DatasetKey,
        snapshot: Snapshot,
        force: bool,
    ) -> Result<DatasetRead> {
        let status = if self.syncing(&snapshot) {
            "syncing"
        } else if self.failing(&snapshot) {
            "failed"
        } else if self.is_stale(access, key, &snapshot).await? {
            "stale"
        } else {
            "synced"
        };
        Ok(result(snapshot, status, force))
    }

    async fn is_stale(
        &self,
        access: &DatasetAccess,
        key: &DatasetKey,
        snapshot: &Snapshot,
    ) -> Result<bool> {
        let freshness = if key.dataset == "meeting_detail"
            && snapshot.data["assignment_info"]["status"] == "unresolved"
        {
            60
        } else {
            self.config
                .datasets
                .get(&key.dataset)
                .map_or(600, |config| config.fresh_for)
        };
        Ok(snapshot.source == SnapshotSource::MycicArchive
            || snapshot.age_seconds() >= freshness
            || self
                .snapshots
                .is_invalidated(access.owner(), &key.dataset, snapshot)
                .await?)
    }

    fn in_force_cooldown(&self, snapshot: &Snapshot) -> bool {
        snapshot.source == SnapshotSource::CampusPortal
            && age(snapshot.updated_at) < self.config.sync.force_cooldown
    }

    fn syncing(&self, snapshot: &Snapshot) -> bool {
        snapshot.status == SnapshotStatus::Syncing
            && snapshot
                .syncing_since
                .is_some_and(|at| age(at) < self.config.sync.lock_ttl)
    }

    fn failing(&self, snapshot: &Snapshot) -> bool {
        snapshot.status == SnapshotStatus::Failed
            && snapshot
                .failed_at
                .is_some_and(|at| age(at) < self.config.sync.failure_backoff)
    }
}

fn age(at: Timestamp) -> u64 {
    laravel::now()
        .timestamp()
        .duration_since(at)
        .as_secs()
        .max(0) as u64
}

fn result(snapshot: Snapshot, status: &str, force: bool) -> DatasetRead {
    let mut meta = json!({
        "data_origin": if snapshot.source == SnapshotSource::MycicArchive { "archive" } else { "snapshot" },
        "status": status, "synced_at": snapshot.synced_at, "requested_fresh": force,
    });
    if let Some(integrity) = snapshot.integrity {
        meta["integrity"] = integrity;
    }
    if status == "failed" {
        meta["error"] = json!("sync_failed");
    }
    DatasetRead {
        data: Some(snapshot.data),
        meta,
    }
}

fn queued_key(access: &DatasetAccess, key: &DatasetKey) -> String {
    format!("{}:queued", SnapshotStore::key(access.owner(), key))
}

fn build_failed_key(access: &DatasetAccess, key: &DatasetKey) -> String {
    format!("{}:build-failed", SnapshotStore::key(access.owner(), key))
}

fn json_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn query_u64(url: &str, name: &str) -> Option<u64> {
    let query = url.split_once('?')?.1.split('#').next()?;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key == name {
            return value.trim().parse().ok();
        }
    }
    None
}
