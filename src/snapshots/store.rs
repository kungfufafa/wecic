use std::time::Duration;

use jiff::Timestamp;
use laravel::cache;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::{Result, scalar};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatasetKey {
    pub dataset: String,
    pub params: Map<String, Value>,
}

impl DatasetKey {
    pub fn new(dataset: impl Into<String>, params: Map<String, Value>) -> Self {
        Self {
            dataset: dataset.into(),
            params,
        }
    }

    pub fn unparameterized(dataset: impl Into<String>) -> Self {
        Self::new(dataset, Map::new())
    }

    pub(crate) fn normalized_params(&self) -> Value {
        let mut normalized: Map<_, _> = self
            .params
            .iter()
            .filter(|(_, value)| !value.is_null() && value.as_str() != Some(""))
            .map(|(name, value)| {
                (
                    name.clone(),
                    scalar(value)
                        .map(Value::String)
                        .unwrap_or_else(|| value.clone()),
                )
            })
            .collect();
        normalized.sort_keys();
        if normalized.is_empty() {
            Value::Array(Vec::new())
        } else {
            Value::Object(normalized)
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotSource {
    CampusPortal,
    MycicArchive,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotStatus {
    Synced,
    Syncing,
    Failed,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Snapshot {
    pub data: Value,
    pub synced_at: Timestamp,
    pub updated_at: Timestamp,
    pub source: SnapshotSource,
    pub status: SnapshotStatus,
    pub syncing_since: Option<Timestamp>,
    pub failed_at: Option<Timestamp>,
    pub error: Option<String>,
    pub integrity: Option<Value>,
}

impl Snapshot {
    pub fn new(data: Value, synced_at: Timestamp, source: SnapshotSource) -> Self {
        Self {
            data,
            synced_at,
            updated_at: laravel::now().timestamp(),
            source,
            status: SnapshotStatus::Synced,
            syncing_since: None,
            failed_at: None,
            error: None,
            integrity: None,
        }
    }

    pub fn age_seconds(&self) -> u64 {
        laravel::now()
            .timestamp()
            .duration_since(self.synced_at)
            .as_secs()
            .max(0) as u64
    }
}

#[derive(Clone)]
pub struct SnapshotStore {
    retention: u64,
}

impl SnapshotStore {
    pub fn new(retention: u64) -> Self {
        Self { retention }
    }

    pub async fn get(&self, owner: &str, key: &DatasetKey) -> Result<Option<Snapshot>> {
        Ok(cache::get(&Self::key(owner, key)).await?)
    }

    pub async fn put(&self, owner: &str, key: &DatasetKey, snapshot: &Snapshot) -> Result<()> {
        cache::put(
            &Self::key(owner, key),
            snapshot,
            Duration::from_secs(self.retention),
        )
        .await?;
        Ok(())
    }

    pub async fn update(
        &self,
        owner: &str,
        key: &DatasetKey,
        apply: impl FnOnce(&mut Snapshot),
    ) -> Result<()> {
        if let Some(mut snapshot) = self.get(owner, key).await? {
            apply(&mut snapshot);
            self.put(owner, key, &snapshot).await?;
        }
        Ok(())
    }

    pub async fn forget(&self, owner: &str, key: &DatasetKey) -> Result<()> {
        cache::forget(&Self::key(owner, key)).await?;
        Ok(())
    }

    pub async fn mark_stale(&self, owner: &str, dataset: &str) -> Result<()> {
        cache::put(
            &Self::stale_key(owner, dataset),
            laravel::now().timestamp(),
            Duration::from_secs(self.retention),
        )
        .await?;
        Ok(())
    }

    pub async fn stale_marker(&self, owner: &str, dataset: &str) -> Result<Option<Timestamp>> {
        Ok(cache::get(&Self::stale_key(owner, dataset)).await?)
    }

    pub async fn is_invalidated(
        &self,
        owner: &str,
        dataset: &str,
        snapshot: &Snapshot,
    ) -> Result<bool> {
        let marker = self.stale_marker(owner, dataset).await?;
        Ok(marker.is_some_and(|at| snapshot.synced_at <= at))
    }

    pub(crate) fn key(owner: &str, key: &DatasetKey) -> String {
        let input = format!("{owner}|{}|{}", key.dataset, key.normalized_params());
        format!(
            "rust_portal_snapshot_{}",
            hex::encode(Sha256::digest(input))
        )
    }

    fn stale_key(owner: &str, dataset: &str) -> String {
        let input = format!("{owner}|{dataset}");
        format!(
            "rust_portal_snapshot_stale_{}",
            hex::encode(Sha256::digest(input))
        )
    }
}
