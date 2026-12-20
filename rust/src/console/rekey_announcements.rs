use std::collections::{BTreeMap, BTreeSet};

use laravel::config::Section;
use laravel::console::{Console, clap, command};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::models::{PortalArchiveVersion, PortalNotification};
use crate::notifications::{
    Baseline, NotificationHistory, NotificationPayload, Urgency, persistence, snapshot_changes,
};

/// Re-keys stored announcement notifications from legacy wording-based IDs to
/// current stable record keys (`portal:rekey-announcement-notifications`).
///
/// Mirrors `App\Console\Commands\RekeyAnnouncementNotificationsCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:rekey-announcement-notifications",
    about = "Re-key stored announcement notifications to current record keys"
)]
pub struct RekeyAnnouncementNotificationsCommand {
    /// Limit re-keying to specific owner hash(es).
    #[arg(long = "owner")]
    pub owners: Vec<String>,
}

#[command]
impl RekeyAnnouncementNotificationsCommand {
    async fn handle(
        self,
        console: &mut Console,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        let target_owners: BTreeSet<String> = if !self.owners.is_empty() {
            self.owners
                .into_iter()
                .map(|o| o.trim().to_owned())
                .filter(|o| !o.is_empty())
                .collect()
        } else {
            PortalNotification::query()
                .filter(PortalNotification::dataset.eq("announcements"))
                .get()
                .await?
                .into_iter()
                .map(|row| row.owner_hash)
                .collect()
        };

        let mut total_rekeyed = 0usize;
        let mut failed_owners = Vec::new();

        for owner_hash in &target_owners {
            match rekey_owner(&config, owner_hash).await {
                Ok(count) => total_rekeyed += count,
                Err(err) => {
                    console.warn(format!("Failed to re-key owner {owner_hash}: {err}"));
                    failed_owners.push(owner_hash.clone());
                }
            }
        }

        if !failed_owners.is_empty() {
            console.error(format!(
                "Re-keyed {total_rekeyed} notification(s), but failed for owner(s): {}",
                failed_owners.join(", ")
            ));
            return Ok(1);
        }

        console.info(format!(
            "Re-keyed {total_rekeyed} announcement notification(s) across {} owner(s).",
            target_owners.len()
        ));
        Ok(0)
    }
}

async fn rekey_owner(config: &PortalConfig, owner_hash: &str) -> laravel::Result<usize> {
    let version = PortalArchiveVersion::query()
        .filter(PortalArchiveVersion::for_owner(owner_hash))
        .filter(PortalArchiveVersion::dataset.eq("announcements"))
        .filter(PortalArchiveVersion::trusted())
        .order_by(PortalArchiveVersion::last_seen_at.desc())
        .order_by(PortalArchiveVersion::id.desc())
        .first()
        .await?;

    let Some(version) = version else {
        return Ok(0);
    };

    let data = version.payload.into_inner();
    let notifications = PortalNotification::query()
        .filter(PortalNotification::for_owner(owner_hash))
        .filter(PortalNotification::dataset.eq("announcements"))
        .get()
        .await?;

    if notifications.is_empty() {
        return Ok(0);
    }

    let mut baseline_map: BTreeMap<String, BTreeMap<String, (Value, String)>> = BTreeMap::new();
    for row in &notifications {
        if let Some(record_key) = row.record_key.as_deref().filter(|k| !k.is_empty()) {
            baseline_map
                .entry(row.r#type.clone())
                .or_default()
                .insert(record_key.to_owned(), (Value::Bool(true), String::new()));
        }
    }
    let baseline: Baseline = serde_json::from_value(json!(baseline_map)).unwrap_or_default();

    let payloads: Vec<NotificationPayload> = notifications
        .iter()
        .map(|row| NotificationPayload {
            kind: row.r#type.clone(),
            dataset: row.dataset.clone(),
            record_key: row.record_key.clone(),
            dedupe_key: row.dedupe_key.clone(),
            title: row.title.clone(),
            body: row.body.clone(),
            url: row.url.clone(),
            urgency: match row.urgency.as_str() {
                "critical" => Urgency::Critical,
                "warning" => Urgency::Warning,
                _ => Urgency::Info,
            },
        })
        .collect();

    let now = laravel::now().timestamp();
    let history: Vec<NotificationHistory<'_>> = notifications
        .iter()
        .zip(&payloads)
        .map(|(row, payload)| NotificationHistory {
            payload,
            created_at: row.created_at.unwrap_or(now),
        })
        .collect();

    let changes = snapshot_changes(config, "announcements", &data, &baseline, &history, now);
    if changes.rekeys.is_empty() {
        return Ok(0);
    }

    let updated = persistence::feed::apply_rekeys(owner_hash, &changes.rekeys).await?;
    Ok(usize::try_from(updated).unwrap_or(usize::MAX))
}
