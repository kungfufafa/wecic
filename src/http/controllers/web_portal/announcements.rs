use laravel::db;
use laravel::http::{IntoResponse, Redirect, Request, Response};
use laravel::{Result, abort};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::extractors::announcement::{legacy_id_of, with_stable_ids};
use crate::models::PortalNotification;
use crate::snapshots::{DataArchive, DatasetKey, SnapshotStore};

use super::{access, lower_hex, render};

const DATASET: &str = "announcements";

pub(crate) async fn show(request: Request) -> Result<Response> {
    let id = request.route("id").ok_or_else(|| abort(404))?;
    let owner = access(&request)?.owner();
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    if let Some(current) = current_id(portal, owner, id).await {
        let _ = follow(owner, id, &current).await;
        let mut location = format!("/announcement/{current}");
        if let Some(query) = request.uri().query() {
            location.push('?');
            location.push_str(query);
        }
        return Ok(Redirect::to(location).into_response());
    }
    Ok(render(&request, "announcements.show", json!({"id": id}))?.into_response())
}

async fn current_id(config: &PortalConfig, owner: &str, id: &str) -> Option<String> {
    let snapshots = SnapshotStore::new(config.sync.snapshot_retention);
    let snapshot = snapshots
        .get(owner, &DatasetKey::unparameterized(DATASET))
        .await
        .ok()
        .flatten();
    if let Some(snapshot) = snapshot {
        if snapshot.data["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == id))
        {
            return None;
        }
        if let Some(current) = alias(&snapshot.data, id) {
            return (current != id).then_some(current);
        }
    }

    let archive = DataArchive::new(config.clone());
    if !archive.archives(DATASET) {
        return None;
    }
    archive
        .versions(owner, DATASET, None)
        .await
        .ok()?
        .into_iter()
        .find_map(|version| alias(&version.payload, id))
        .filter(|current| current != id)
}

fn alias(data: &Value, id: &str) -> Option<String> {
    let mut items: Vec<_> = data["items"]
        .as_array()?
        .iter()
        .filter(|item| item["id"].as_str().is_some_and(|id| lower_hex(id, 40)))
        .cloned()
        .collect();
    for item in &mut items {
        if !item["legacy_id"].is_string() {
            item["legacy_id"] = item["id"].clone();
        }
    }
    with_stable_ids(&mut items);
    items.into_iter().rev().find_map(|item| {
        let matches_id = item["legacy_id"] == id || legacy_id_of(&item).as_deref() == Some(id);
        let current = item["id"].as_str().filter(|id| lower_hex(id, 40))?;
        matches_id.then(|| current.to_owned())
    })
}

async fn follow(owner: &str, old: &str, current: &str) -> Result<()> {
    let old_link = format!("/announcement/{old}");
    let old_reminder = format!("announcement-{old}");
    let notifications = PortalNotification::query()
        .filter(PortalNotification::for_owner(owner))
        .filter(db::any([
            PortalNotification::dataset.eq(DATASET) & PortalNotification::record_key.eq(old),
            PortalNotification::record_key.eq(&old_reminder),
            PortalNotification::url.like(format!("{old_link}%")),
        ]))
        .get()
        .await?;

    for mut notification in notifications {
        let key = match notification.record_key.as_deref() {
            Some(key) if key == old_reminder => Some(format!("announcement-{current}")),
            Some(key) if key == old && notification.dataset.as_deref() == Some(DATASET) => {
                Some(current.to_owned())
            }
            _ => None,
        };
        let url = notification
            .url
            .as_deref()
            .and_then(|url| url.strip_prefix(&old_link))
            .filter(|suffix| suffix.is_empty() || suffix.starts_with(['?', '#']))
            .map(|suffix| format!("/announcement/{current}{suffix}"));
        if key.is_some() || url.is_some() {
            let mut update = notification.update();
            if let Some(key) = key {
                update = update.record_key(key);
            }
            if let Some(url) = url {
                update = update.url(url);
            }
            update.await?;
        }
    }
    Ok(())
}
