use std::collections::{BTreeMap, BTreeSet};

use laravel::cache::{self, Repository};
use laravel::time::{Timestamp, ToSpan};
use laravel::{Result, db};
use serde::{Deserialize, Serialize};

use crate::models::{PortalNotification, PortalPushToken};

use super::super::{Delivery, ExpoPush, PendingReceipt, payload::dedupe};
use super::devices::{list_tokens, owned_tokens};
use super::feed::{owned_notifications, push_payload, unread_count};

const RECEIPT_LIFETIME_HOURS: i64 = 24;

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Receipt {
    token: String,
    registration_id: i64,
    registered_at: Option<Timestamp>,
    expires_at: Timestamp,
}

type Receipts = BTreeMap<String, Receipt>;

/// Sends unread notifications only to device registrations belonging to this owner.
/// Accepted tickets are saved even when Expo reports a retryable failure in a later batch.
pub async fn send(expo: &ExpoPush, owner_hash: &str, notification_ids: &[i64]) -> Result<Delivery> {
    if notification_ids.is_empty() {
        return Ok(Delivery::default());
    }
    let notifications = owned_notifications(owner_hash)
        .filter(PortalNotification::id.is_in(notification_ids) & PortalNotification::unread())
        .order_by(PortalNotification::id.asc())
        .get()
        .await?
        .into_iter()
        .map(push_payload)
        .collect::<Result<Vec<_>>>()?;
    if notifications.is_empty() {
        return Ok(Delivery::default());
    }
    let devices = list_tokens(owner_hash).await?;
    if devices.is_empty() {
        return Ok(Delivery::default());
    }
    let tokens: Vec<_> = devices.iter().map(|device| device.token.clone()).collect();
    let badge = usize::try_from(unread_count(owner_hash).await?)?;
    let store = cache::store("database")?;
    let key = receipt_key(owner_hash);
    let delivery = expo.send(&notifications, &tokens, badge).await;
    if !delivery.pending.is_empty() {
        let expires_at = laravel::now()
            .timestamp()
            .checked_add(RECEIPT_LIFETIME_HOURS.hours())?;
        let by_token: BTreeMap<_, _> = devices
            .iter()
            .map(|device| (&device.token, device))
            .collect();
        let receipts = delivery.pending.iter().filter_map(|ticket| {
            let device = by_token.get(&ticket.token)?;
            Some((
                ticket.id.clone(),
                Receipt {
                    token: ticket.token.clone(),
                    registration_id: device.id,
                    registered_at: device.updated_at,
                    expires_at,
                },
            ))
        });
        update_receipts(&store, &key, |pending| pending.extend(receipts)).await?;
    }
    delete_invalid(
        owner_hash,
        devices
            .iter()
            .filter(|device| delivery.unregistered.contains(&device.token))
            .map(|device| (device.id, device.token.as_str(), device.updated_at)),
    )
    .await?;
    Ok(delivery)
}

/// Polls saved Expo tickets. Missing and retryable receipts stay queued; completed tickets are removed.
pub async fn check_receipts(expo: &ExpoPush, owner_hash: &str) -> Result<Delivery> {
    let store = cache::store("database")?;
    let key = receipt_key(owner_hash);
    let checked = read_receipts(&store, &key).await?;
    if checked.is_empty() {
        return Ok(Delivery::default());
    }
    let pending: Vec<_> = checked
        .iter()
        .map(|(id, receipt)| PendingReceipt {
            id: id.clone(),
            token: receipt.token.clone(),
        })
        .collect();
    let delivery = expo.receipts(&pending).await;
    let remaining: BTreeSet<_> = delivery
        .pending
        .iter()
        .map(|receipt| receipt.id.as_str())
        .collect();
    delete_invalid(
        owner_hash,
        checked
            .iter()
            .filter(|(id, receipt)| {
                !remaining.contains(id.as_str()) && delivery.unregistered.contains(&receipt.token)
            })
            .map(|(_, receipt)| {
                (
                    receipt.registration_id,
                    receipt.token.as_str(),
                    receipt.registered_at,
                )
            }),
    )
    .await?;
    update_receipts(&store, &key, |pending| {
        pending.retain(|id, receipt| {
            remaining.contains(id.as_str()) || checked.get(id) != Some(receipt)
        });
    })
    .await?;
    Ok(delivery)
}

async fn delete_invalid<'a>(
    owner_hash: &str,
    registrations: impl Iterator<Item = (i64, &'a str, Option<Timestamp>)>,
) -> Result<()> {
    let mut registrations = registrations.peekable();
    if registrations.peek().is_none() {
        return Ok(());
    }
    db::transaction(async move |_| {
        for (id, token, registered_at) in registrations {
            let registration = owned_tokens(owner_hash)
                .filter(PortalPushToken::id.eq(id) & PortalPushToken::token.eq(token));
            if registration
                .clone()
                .lock_for_update()
                .first()
                .await?
                .is_some_and(|device| device.updated_at == registered_at)
            {
                registration.delete().await?;
            }
        }
        Ok(())
    })
    .await
}

fn receipt_key(owner_hash: &str) -> String {
    format!("portal-push-receipts:{}", dedupe(&[owner_hash]))
}

async fn read_receipts(store: &Repository, key: &str) -> Result<Receipts> {
    let mut receipts: Receipts = store.get(key).await?.unwrap_or_default();
    let now = laravel::now().timestamp();
    receipts.retain(|_, receipt| receipt.expires_at > now);
    Ok(receipts)
}

async fn update_receipts(
    store: &Repository,
    key: &str,
    update: impl FnOnce(&mut Receipts),
) -> Result<()> {
    let lock = store.lock(&format!("{key}:lock"), 30.seconds());
    lock.block(5.seconds())
        .get(|| async {
            let mut pending = read_receipts(store, key).await?;
            update(&mut pending);
            if pending.is_empty() {
                store.forget(key).await?;
            } else {
                store
                    .put(key, pending, RECEIPT_LIFETIME_HOURS.hours())
                    .await?;
            }
            Ok(())
        })
        .await
}
