use std::collections::BTreeSet;

use laravel::cache;
use laravel::config::Section;
use laravel::console::{Console, clap, command};
use laravel::time::SignedDuration;

use crate::config::portal::PortalConfig;
use crate::jobs::runtime::{delete_stored_file, store_and_dispatch_notifications};
use crate::jobs::{FlushPortalOutboxJob, SendPortalOutboxJob};
use crate::models::{PortalOfflineAccount, PortalOutboxItem};
use crate::notifications::{NotificationPayload, Urgency};

/// Expires overdue outbox items, recovers abandoned `sending` items, and dispatches
/// background outbox senders for accounts with usable credentials (`portal:send-outbox`).
///
/// Mirrors `App\Console\Commands\SendPortalOutboxCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:send-outbox",
    about = "Expire overdue outbox items and dispatch background outbox senders"
)]
pub struct SendPortalOutboxCommand;

#[command]
impl SendPortalOutboxCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        if !config.outbox.enabled {
            console.info("Portal outbox is disabled.");
            return Ok(0);
        }

        let pending_items = PortalOutboxItem::query()
            .filter(PortalOutboxItem::pending())
            .get()
            .await?;

        let owners: BTreeSet<String> = pending_items
            .into_iter()
            .map(|item| item.owner_hash)
            .collect();

        let credential_days = i64::from(config.background_sync.credential_days.max(1));
        let now = laravel::now().timestamp();
        let mut expired_total = 0usize;
        let mut recovered_total = 0usize;
        let mut dispatched_total = 0usize;

        for owner_hash in &owners {
            let lock = cache::lock(
                &FlushPortalOutboxJob::lock_key(owner_hash),
                SignedDuration::from_secs(60),
            )?;
            if !lock.acquire().await? {
                continue;
            }

            let owner_result = async {
                let items = PortalOutboxItem::query()
                    .filter(PortalOutboxItem::for_owner(owner_hash))
                    .filter(PortalOutboxItem::pending())
                    .get()
                    .await?;

                let mut notifications = Vec::new();
                let mut still_queued = false;

                for mut item in items {
                    if item.status == PortalOutboxItem::STATUS_SENDING {
                        let reason = "Pengiriman sebelumnya terhenti sebelum sempat dikonfirmasi.";
                        item.update()
                            .status(PortalOutboxItem::STATUS_UNVERIFIED)
                            .last_error(reason)
                            .await?;
                        recovered_total += 1;
                        notifications.push(NotificationPayload {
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
                        continue;
                    }

                    if item.deadline_at.is_some_and(|deadline| deadline <= now) {
                        if let Some(path) = item.file_path.as_deref() {
                            let _ = delete_stored_file(std::path::Path::new(path));
                        }
                        let reason = "Tenggat waktu sudah lewat sebelum terkirim.";
                        item.update()
                            .file_path(None::<String>)
                            .status(PortalOutboxItem::STATUS_EXPIRED)
                            .last_error(reason)
                            .await?;
                        expired_total += 1;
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

                    still_queued = true;
                }

                if !notifications.is_empty() {
                    store_and_dispatch_notifications(owner_hash, &notifications).await?;
                }

                if still_queued
                    && let Some(account) = PortalOfflineAccount::query()
                        .filter(PortalOfflineAccount::owner_hash.eq(owner_hash))
                        .filter(PortalOfflineAccount::with_usable_credentials(
                            credential_days,
                        ))
                        .first()
                        .await?
                {
                    let attempt_key = SendPortalOutboxJob::attempt_key(account.id);
                    if cache::add(&attempt_key, true, SignedDuration::from_secs(900)).await? {
                        SendPortalOutboxJob::new(account.id).dispatch().await?;
                        dispatched_total += 1;
                    }
                }

                Ok::<(), laravel::Error>(())
            }
            .await;

            let _ = lock.release().await;
            owner_result?;
        }

        console.info(format!(
            "Outbox pass complete: expired={expired_total}, recovered={recovered_total}, dispatched={dispatched_total}."
        ));
        Ok(0)
    }
}
