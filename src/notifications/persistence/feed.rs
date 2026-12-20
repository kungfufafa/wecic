use laravel::Result;
use laravel::db::{self, Builder};
use laravel::model::{FoundOrCreated, create};
use laravel::time::Timestamp;

use crate::models::PortalNotification;

use super::super::{
    NotificationPayload, Rekey, StoredNotification, Urgency, payload::internal_url,
};

pub(super) fn owned_notifications(owner_hash: &str) -> Builder<PortalNotification> {
    PortalNotification::query().filter(PortalNotification::for_owner(owner_hash))
}

pub async fn store_notifications(
    owner_hash: &str,
    notifications: &[NotificationPayload],
) -> Result<Vec<PortalNotification>> {
    let mut created = Vec::new();
    for payload in notifications {
        let record_key = payload.record_key.as_deref().map(truncate_key);
        let title: String = payload.title.chars().take(255).collect();
        let url = payload.url.as_deref().and_then(internal_url);
        let urgency = match payload.urgency {
            Urgency::Critical => "critical",
            Urgency::Warning => "warning",
            Urgency::Info => "info",
        };
        if let FoundOrCreated::Created(model) = PortalNotification::first_or_create(
            PortalNotification::for_owner(owner_hash)
                & PortalNotification::dedupe_key.eq(&payload.dedupe_key),
            create!(PortalNotification {
                owner_hash,
                r#type: &payload.kind,
                dataset: payload.dataset.clone(),
                record_key,
                dedupe_key: &payload.dedupe_key,
                title,
                body: payload.body.clone(),
                url,
                urgency,
            }),
        )
        .found_or_created()
        .await?
        {
            created.push(model);
        }
    }
    Ok(created)
}

pub async fn unread_count(owner_hash: &str) -> Result<u64> {
    owned_notifications(owner_hash)
        .filter(PortalNotification::unread())
        .count()
        .await
}

pub struct NotificationPage {
    pub items: Vec<PortalNotification>,
    pub has_more: bool,
}

pub async fn latest(
    owner_hash: &str,
    limit: usize,
    unread_only: bool,
    before_id: Option<i64>,
) -> Result<NotificationPage> {
    let mut query = owned_notifications(owner_hash);
    if unread_only {
        query = query.filter(PortalNotification::unread());
    }
    if let Some(id) = before_id {
        query = query.filter(PortalNotification::id.lt(id));
    }
    let mut items = query
        .order_by(PortalNotification::id.desc())
        .limit(u64::try_from(limit.saturating_add(1))?.min(i64::MAX as u64))
        .get()
        .await?;
    let has_more = items.len() > limit;
    items.truncate(limit);
    Ok(NotificationPage { items, has_more })
}

pub async fn mark_read(
    owner_hash: &str,
    ids: Option<&[i64]>,
    up_to_id: Option<i64>,
    now: Timestamp,
) -> Result<u64> {
    let mut query = owned_notifications(owner_hash).filter(PortalNotification::unread());
    if let Some(ids) = ids {
        if ids.is_empty() {
            return Ok(0);
        }
        query = query.filter(PortalNotification::id.is_in(ids));
    }
    if let Some(id) = up_to_id {
        query = query.filter(PortalNotification::id.le(id));
    }
    query.update().read_at(now).await
}

pub async fn apply_rekeys(owner_hash: &str, rekeys: &[Rekey]) -> Result<u64> {
    db::transaction(async |_| {
        let mut count = 0;
        for rekey in rekeys {
            let mut update = owned_notifications(owner_hash)
                .filter(
                    PortalNotification::dataset.eq(&rekey.dataset)
                        & PortalNotification::r#type.eq(&rekey.kind)
                        & PortalNotification::record_key.eq(truncate_key(&rekey.old_key)),
                )
                .update()
                .record_key(truncate_key(&rekey.new_key));
            if let Some(url) = rekey.url.as_deref().and_then(internal_url) {
                update = update.url(url);
            }
            count += update.await?;
        }
        Ok(count)
    })
    .await
}

fn truncate_key(key: &str) -> String {
    key.chars().take(255).collect()
}

pub(super) fn push_payload(model: PortalNotification) -> Result<StoredNotification> {
    Ok(StoredNotification {
        id: u64::try_from(model.id)?,
        payload: NotificationPayload {
            kind: model.r#type,
            dataset: model.dataset,
            record_key: model.record_key,
            dedupe_key: model.dedupe_key,
            title: model.title,
            body: model.body,
            url: model.url,
            urgency: match model.urgency.as_str() {
                "critical" => Urgency::Critical,
                "warning" => Urgency::Warning,
                _ => Urgency::Info,
            },
        },
    })
}
