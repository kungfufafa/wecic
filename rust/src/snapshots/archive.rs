use std::collections::BTreeMap;

use jiff::Timestamp;
use laravel::{db, model::create};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{config::portal::PortalConfig, models::PortalArchiveVersion};

use super::{
    DatasetKey, Result, Snapshot, SnapshotSource, SnapshotStore,
    diff::{at, canonical, record_key},
    entries, legacy, scalar,
};

type Version = PortalArchiveVersion;

#[derive(Clone)]
pub struct DataArchive {
    config: PortalConfig,
}

#[derive(Debug)]
pub struct ArchiveRead {
    pub data: Value,
    pub seen_at: Timestamp,
    pub integrity: Option<Value>,
}

impl DataArchive {
    pub fn new(config: PortalConfig) -> Self {
        Self { config }
    }

    pub fn archives(&self, dataset: &str) -> bool {
        self.settings(dataset).is_some()
    }

    fn settings(&self, dataset: &str) -> Option<&Value> {
        self.config.archive.enabled.then_some(())?;
        self.config.datasets.get(dataset)?.archive.as_ref()
    }

    pub async fn record(
        &self,
        owner: &str,
        key: &DatasetKey,
        data: Value,
        seen_at: Timestamp,
    ) -> Result<ArchiveRead> {
        let passthrough = || ArchiveRead {
            data: data.clone(),
            seen_at,
            integrity: None,
        };
        let Some(settings) = self.settings(&key.dataset).filter(|_| student(owner)) else {
            return Ok(passthrough());
        };
        let mut content = data.clone();
        for path in entries(&settings["exclude"])
            .iter()
            .filter_map(Value::as_str)
        {
            exclude(&mut content, path);
        }
        let hash = hex::encode(Sha256::digest(legacy::php_json(&canonical(
            &content,
            &self.config.archive.volatile_keys,
        ))));
        let group = group(owner, key);
        let mut trusted = current(&group).await?;
        let findings = if let Some(trusted) = &mut trusted {
            if trusted.content_hash == hash {
                let seen_count = trusted.seen_count + 1;
                trusted
                    .update()
                    .seen_count(seen_count)
                    .last_seen_at(seen_at)
                    .await?;
                dismiss(&group).await?;
                return Ok(passthrough());
            }
            inspect(settings, &trusted.payload, &content)
        } else if !readable(settings, &content) {
            return Ok(passthrough());
        } else {
            Vec::new()
        };
        let mut previous = Version::query()
            .filter(group.clone())
            .filter(Version::content_hash.eq(&hash))
            .latest(Version::sighting)
            .first()
            .await?;
        let held = !findings.is_empty();
        let status = if held {
            Version::STATUS_SUSPECT
        } else {
            Version::STATUS_TRUSTED
        };
        let version = if let Some(version) = previous
            .as_mut()
            .filter(|version| !held || version.status != Version::STATUS_TRUSTED)
        {
            let seen_count = version.seen_count + 1;
            let rejected = held && version.status == Version::STATUS_REJECTED;
            let status = if rejected {
                Version::STATUS_REJECTED
            } else {
                status
            };
            let resolved = if rejected { version.resolved_at } else { None };
            version
                .update()
                .status(status)
                .seen_count(seen_count)
                .last_seen_at(seen_at)
                .trusted_at((!held).then_some(seen_at))
                .resolved_at(resolved)
                .findings(held.then(|| json!(findings)))
                .await?;
            previous.take().expect("updated version")
        } else {
            let params = if key.params.is_empty() {
                json!([])
            } else {
                json!(key.params)
            };
            let subject = entries(&settings["subject"])
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|path| scalar(at(&content, path)))
                .find(|text| !text.trim().is_empty())
                .map(|text| text.trim().chars().take(191).collect::<String>());
            let version = create!(Version {
                owner_hash: owner,
                dataset: &key.dataset,
                params_hash: key.params_hash(),
                params: params,
                subject: subject,
                content_hash: hash,
                sighting: previous.map_or(0, |row| row.sighting + 1),
                payload: content,
                status: status,
                first_seen_at: seen_at,
                last_seen_at: seen_at,
                seen_count: 1,
                trusted_at: (!held).then_some(seen_at),
                findings: held.then(|| json!(findings)),
            })
            .await?;
            self.prune(&group).await?;
            version
        };
        if held && let Some(trusted) = trusted {
            return Ok(ArchiveRead {
                integrity: Some(integrity(&version, &trusted)),
                seen_at: trusted.last_seen_at.unwrap_or(seen_at),
                data: trusted.payload.into_inner(),
            });
        }
        dismiss(&group).await?;
        Ok(passthrough())
    }

    pub async fn restore(&self, owner: &str, key: &DatasetKey) -> Result<Option<ArchiveRead>> {
        if !student(owner) || !self.archives(&key.dataset) {
            return Ok(None);
        }
        let group = group(owner, key);
        let Some(current) = current(&group).await? else {
            return Ok(None);
        };
        let seen_at = current
            .last_seen_at
            .or(current.updated_at)
            .unwrap_or_else(|| laravel::now().timestamp());
        let pending = Version::query()
            .filter(group)
            .filter(db::any([
                Version::status.eq(Version::STATUS_SUSPECT),
                Version::status.eq(Version::STATUS_REJECTED),
            ]))
            .filter(Version::last_seen_at.gt(seen_at))
            .latest(Version::last_seen_at)
            .latest(Version::id)
            .first()
            .await?;
        let integrity = pending.as_ref().map(|pending| integrity(pending, &current));
        Ok(Some(ArchiveRead {
            data: current.payload.into_inner(),
            seen_at,
            integrity,
        }))
    }

    pub async fn versions(
        &self,
        owner: &str,
        dataset: &str,
        params_hash: Option<&str>,
    ) -> Result<Vec<Version>> {
        let mut query = Version::query()
            .filter(Version::for_owner(owner))
            .filter(Version::dataset.eq(dataset));
        if let Some(hash) = params_hash {
            query = query.filter(Version::params_hash.eq(hash));
        }
        Ok(query
            .latest(Version::last_seen_at)
            .latest(Version::id)
            .get()
            .await?)
    }

    pub async fn find(&self, owner: &str, id: i64) -> Result<Option<Version>> {
        Ok(Version::query()
            .filter(Version::for_owner(owner))
            .filter(Version::id.eq(id))
            .first()
            .await?)
    }

    pub async fn baseline(&self, version: &Version) -> Result<Option<Version>> {
        let trusted = version.status == Version::STATUS_TRUSTED;
        let Some(at) = (if trusted {
            version.trusted_at
        } else {
            version.last_seen_at
        }) else {
            return Ok(None);
        };
        let group = db::all([
            Version::for_owner(&version.owner_hash),
            Version::for_dataset(&version.dataset, &version.params_hash),
        ]);
        let query = Version::query()
            .filter(group)
            .filter(Version::trusted())
            .filter(Version::id.ne(version.id));
        let before = if trusted {
            db::any([
                Version::trusted_at.lt(at),
                db::all([Version::trusted_at.eq(at), Version::id.lt(version.id)]),
            ])
        } else {
            Version::trusted_at.le(at)
        };
        Ok(query
            .filter(before)
            .latest(Version::trusted_at)
            .latest(Version::id)
            .first()
            .await?)
    }

    pub async fn resolve(
        &self,
        snapshots: &SnapshotStore,
        owner: &str,
        id: i64,
        accept: bool,
    ) -> Result<Option<Version>> {
        let Some(mut version) = self.find(owner, id).await? else {
            return Ok(None);
        };
        let now = laravel::now().timestamp();
        let key = DatasetKey::new(
            &version.dataset,
            version
                .params
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        );
        if accept {
            version
                .update()
                .status(Version::STATUS_TRUSTED)
                .trusted_at(now)
                .resolved_at(now)
                .await?;
            let snapshot = Snapshot::new(
                (*version.payload).clone(),
                version.last_seen_at.unwrap_or(now),
                SnapshotSource::CampusPortal,
            );
            snapshots.put(owner, &key, &snapshot).await?;
        } else if version.status != Version::STATUS_TRUSTED {
            version
                .update()
                .status(Version::STATUS_REJECTED)
                .resolved_at(now)
                .await?;
            let integrity = current(&group(owner, &key))
                .await?
                .as_ref()
                .map(|trusted| integrity(&version, trusted));
            snapshots
                .update(owner, &key, |snapshot| snapshot.integrity = integrity)
                .await?;
        }
        Ok(Some(version))
    }

    pub async fn delete_owner(&self, owner: &str) -> Result<u64> {
        Ok(Version::query()
            .filter(Version::for_owner(owner))
            .delete()
            .await?)
    }

    async fn prune(&self, group: &db::Condition) -> Result<()> {
        let mut query = Version::query()
            .filter(group.clone())
            .filter(Version::status.ne(Version::STATUS_SUSPECT));
        if let Some(current) = current(group).await? {
            query = query.filter(Version::id.ne(current.id));
        }
        let rows = query
            .latest(Version::last_seen_at)
            .latest(Version::id)
            .get()
            .await?;
        for row in rows
            .into_iter()
            .skip(self.config.archive.max_versions.max(2) - 1)
        {
            Version::query()
                .filter(Version::id.eq(row.id))
                .delete()
                .await?;
        }
        Ok(())
    }
}

impl DatasetKey {
    pub fn params_hash(&self) -> String {
        legacy::params_hash(&self.normalized_params())
    }
}

pub(crate) fn student(owner: &str) -> bool {
    owner
        .strip_prefix("student_")
        .is_some_and(|suffix| !suffix.is_empty())
}

fn group(owner: &str, key: &DatasetKey) -> db::Condition {
    db::all([
        Version::for_owner(owner),
        Version::for_dataset(&key.dataset, &key.params_hash()),
    ])
}

async fn current(group: &db::Condition) -> Result<Option<Version>> {
    Ok(Version::query()
        .filter(group.clone())
        .filter(Version::trusted())
        .latest(Version::trusted_at)
        .latest(Version::id)
        .first()
        .await?)
}

async fn dismiss(group: &db::Condition) -> Result<()> {
    let rows = Version::query()
        .filter(group.clone())
        .filter(Version::status.eq(Version::STATUS_SUSPECT))
        .get()
        .await?;
    for mut row in rows {
        row.update()
            .status(Version::STATUS_DISMISSED)
            .resolved_at(laravel::now().timestamp())
            .await?;
    }
    Ok(())
}

fn integrity(version: &Version, trusted: &Version) -> Value {
    json!({"status": version.status, "version_id": version.id, "findings": version.findings,
        "detected_at": version.first_seen_at, "trusted_seen_at": trusted.last_seen_at})
}

fn exclude(content: &mut Value, path: &str) {
    if let Some((head, tail)) = path.split_once('.') {
        if head == "*" {
            if let Some(items) = content.as_array_mut() {
                for item in items {
                    exclude(item, tail);
                }
            }
        } else if let Some(child) = content.get_mut(head) {
            exclude(child, tail);
        }
    } else if let Some(fields) = content.as_object_mut() {
        fields.remove(path);
    }
}

fn normalized(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            if text.trim().is_empty() {
                Value::Null
            } else {
                json!(text.trim())
            }
        }
        Value::Array(items) if items.is_empty() => Value::Null,
        Value::Object(fields) if fields.is_empty() => Value::Null,
        Value::Array(_) | Value::Object(_) => json!(legacy::php_json(value)),
        _ => value.clone(),
    }
}

fn matches(matcher: &Value, value: &Value) -> bool {
    let numeric = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok());
    match matcher {
        Value::Null => true,
        Value::Array(items) => items.iter().any(|matcher| matches(matcher, value)),
        Value::String(pattern) => match pattern.as_str() {
            "@any" => true,
            "@empty" => value.is_null(),
            "@filled" => !value.is_null(),
            "@true" => value == true,
            "@false" => value == false,
            "@positive" => numeric(value).is_some_and(|value| value > 0.0),
            "@zero" => numeric(value) == Some(0.0),
            pattern => {
                !value.is_boolean()
                    && scalar(value)
                        .is_some_and(|text| text.to_lowercase() == pattern.to_lowercase())
            }
        },
        Value::Number(number) => number.as_f64() == numeric(value),
        _ => matcher == value,
    }
}

fn readable(settings: &Value, data: &Value) -> bool {
    settings["requires"].as_object().is_none_or(|requirements| {
        requirements
            .iter()
            .all(|(path, matcher)| matches(matcher, &normalized(at(data, path))))
    })
}

fn records<'a>(data: &'a Value, path: &str) -> Vec<(&'a Value, &'a Value)> {
    if let Some((parent, child)) = path.split_once(".*.") {
        entries(at(data, parent))
            .iter()
            .flat_map(|parent| {
                entries(at(parent, child))
                    .iter()
                    .map(move |item| (item, parent))
            })
            .collect()
    } else {
        entries(at(data, path))
            .iter()
            .map(|item| (item, &Value::Null))
            .collect()
    }
}

fn inspect(settings: &Value, old: &Value, new: &Value) -> Vec<Value> {
    if !readable(settings, new) {
        let label = settings["label"].as_str().unwrap_or_default();
        return vec![
            json!({"rule": "requires", "label": label, "message": format!("Portal tidak lagi menampilkan {label}, padahal sebelumnya ada.")}),
        ];
    }
    let mut findings = Vec::new();
    for guard in entries(&settings["guards"]) {
        let label = guard["label"].as_str().unwrap_or_default();
        let rule = guard["type"].as_str().unwrap_or_default();
        let from = guard
            .get("from")
            .cloned()
            .unwrap_or_else(|| json!("@filled"));
        let path = guard["records"].as_str().unwrap_or_default();
        let display = |value: &Value| {
            let text = scalar(value).unwrap_or_else(|| "—".to_owned());
            guard["display"][&text].as_str().unwrap_or(&text).to_owned()
        };
        let message = match rule {
            "count" => {
                let before = records(old, path).len();
                let after = records(new, path).len();
                (after < before)
                    .then(|| format!("{label} berkurang dari {before} menjadi {after}."))
            }
            "field" => {
                let path = guard["path"].as_str().unwrap_or_default();
                let before = normalized(at(old, path));
                let after = normalized(at(new, path));
                (matches(&from, &before) && before != after).then(|| {
                    format!(
                        "{label} berubah: {} → {}.",
                        display(&before),
                        display(&after)
                    )
                })
            }
            "values" => {
                let field = guard["field"].as_str().unwrap_or_default();
                let key = entries(&guard["key"]);
                let values = |data: &Value| {
                    records(data, path)
                        .into_iter()
                        .filter_map(|(item, parent)| {
                            Some((record_key(item, parent, key)?, normalized(at(item, field))))
                        })
                        .collect::<BTreeMap<_, _>>()
                };
                let before = values(old);
                let after = values(new);
                let changes: Vec<_> = before
                    .iter()
                    .filter(|(_, value)| matches(&from, value))
                    .filter_map(|(key, value)| match after.get(key) {
                        Some(next) if next == value => None,
                        Some(next) => {
                            Some(format!("{key}: {} → {}", display(value), display(next)))
                        }
                        None => Some(format!("{key} ({})", display(value))),
                    })
                    .collect();
                (!changes.is_empty()).then(|| {
                    format!(
                        "{label}: {}.",
                        changes.into_iter().take(5).collect::<Vec<_>>().join(", ")
                    )
                })
            }
            _ => None,
        };
        if let Some(message) = message {
            findings.push(json!({"rule": rule, "label": label, "message": message}));
        }
    }
    findings
}
