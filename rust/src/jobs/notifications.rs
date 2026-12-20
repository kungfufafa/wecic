use laravel::cache;
use laravel::config::Section;
use laravel::queue::{Queueable, job};
use laravel::time::{SignedDuration, ToSpan, tz::TimeZone};

use crate::config::portal::PortalConfig;
use crate::config::services::ServicesConfig;
use crate::jobs::runtime::{
    archived_action_center, latest_trusted_archive_snapshot, owner_hash_for_username,
    store_and_dispatch_notifications,
};
use crate::models::{PortalNotification, PortalPushToken};
use crate::notifications::{
    AwayReminders, ExpoPush, NotificationPayload, StoredNotification, Urgency,
    attendance_reminders, deadline_reminders, follow_up,
};
use crate::portal::{PortalClient, PortalSessionManager};

/// Evaluates away deadline & attendance reminders for a student with push tokens.
///
/// Mirrors `App\Jobs\SendAwayRemindersJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct SendAwayRemindersJob {
    pub owner_hash: String,
}

impl SendAwayRemindersJob {
    #[must_use]
    pub fn new(owner_hash: impl Into<String>) -> Self {
        Self {
            owner_hash: owner_hash.into(),
        }
    }
}

#[job(
    name = "wecic::jobs::SendAwayRemindersJob",
    queue = "default",
    timeout = 60.seconds(),
    unique_for = 600.seconds()
)]
impl SendAwayRemindersJob {
    fn unique_id(&self) -> String {
        self.owner_hash.clone()
    }

    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        if !config.mobile.away_reminders {
            return Ok(());
        }

        let has_push_devices = PortalPushToken::query()
            .filter(PortalPushToken::for_owner(&self.owner_hash))
            .exists()
            .await?;
        if !has_push_devices {
            return Ok(());
        }

        let actions = archived_action_center(&self.owner_hash, &config).await?;
        let dashboard = latest_trusted_archive_snapshot(&self.owner_hash, "dashboard").await?;

        let evaluator = AwayReminders {
            now: laravel::now().timestamp(),
            has_push_devices,
            online_last_active: None,
            actions: &actions,
            dashboard: dashboard.as_ref(),
        };

        let reminders = evaluator.evaluate(&config);
        store_and_dispatch_notifications(&self.owner_hash, &reminders).await?;
        Ok(())
    }
}

/// Delivers unread portal notifications to a student's registered Expo push tokens.
///
/// Mirrors `App\Jobs\SendPortalPushNotificationsJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct SendPortalPushNotificationsJob {
    pub owner_hash: String,
    pub notification_ids: Vec<i64>,
}

impl SendPortalPushNotificationsJob {
    #[must_use]
    pub fn new(owner_hash: impl Into<String>, notification_ids: Vec<i64>) -> Self {
        Self {
            owner_hash: owner_hash.into(),
            notification_ids,
        }
    }
}

#[job(
    name = "wecic::jobs::SendPortalPushNotificationsJob",
    queue = "default",
    tries = 3,
    backoff = [30.seconds(), 120.seconds()],
    timeout = 60.seconds()
)]
impl SendPortalPushNotificationsJob {
    async fn handle(self, services: Section<ServicesConfig>) -> laravel::Result<()> {
        if self.notification_ids.is_empty() {
            return Ok(());
        }

        let notifications = PortalNotification::query()
            .filter(PortalNotification::for_owner(&self.owner_hash))
            .filter(PortalNotification::unread())
            .filter(PortalNotification::id.is_in(self.notification_ids))
            .get()
            .await?;
        if notifications.is_empty() {
            return Ok(());
        }

        let tokens: Vec<String> = PortalPushToken::query()
            .filter(PortalPushToken::for_owner(&self.owner_hash))
            .get()
            .await?
            .into_iter()
            .map(|row| row.token)
            .collect();
        if tokens.is_empty() {
            return Ok(());
        }

        let unread_count = PortalNotification::query()
            .filter(PortalNotification::for_owner(&self.owner_hash))
            .filter(PortalNotification::unread())
            .count()
            .await?;
        let unread_badge = usize::try_from(unread_count).unwrap_or(0);

        let stored: Vec<StoredNotification> = notifications
            .into_iter()
            .map(|row| StoredNotification {
                id: u64::try_from(row.id).unwrap_or(0),
                payload: NotificationPayload {
                    kind: row.r#type,
                    dataset: row.dataset,
                    record_key: row.record_key,
                    dedupe_key: row.dedupe_key,
                    title: row.title,
                    body: row.body,
                    url: row.url,
                    urgency: match row.urgency.as_str() {
                        "critical" => Urgency::Critical,
                        "warning" => Urgency::Warning,
                        _ => Urgency::Info,
                    },
                },
            })
            .collect();

        let expo = ExpoPush::new(&services);
        let delivery = expo.send(&stored, &tokens, unread_badge).await;

        if !delivery.unregistered.is_empty() {
            let dead: Vec<String> = delivery.unregistered.into_iter().collect();
            PortalPushToken::query()
                .filter(PortalPushToken::for_owner(&self.owner_hash))
                .filter(PortalPushToken::token.is_in(dead))
                .delete()
                .await?;
        }

        if let Some(failure) = delivery.failure {
            return Err(
                std::io::Error::other(format!("Expo push delivery failed: {failure:?}")).into(),
            );
        }

        Ok(())
    }
}

/// Scans an active session's datasets for upcoming deadlines & attendance reminders
/// and schedules the next follow-up scan.
///
/// Mirrors `App\Jobs\ScanPortalNotificationsJob` on the `default` queue.
#[derive(Debug, Clone, Queueable)]
pub struct ScanPortalNotificationsJob {
    pub session_token: String,
    pub follow_up: bool,
}

impl ScanPortalNotificationsJob {
    #[must_use]
    pub fn new(session_token: impl Into<String>, follow_up: bool) -> Self {
        Self {
            session_token: session_token.into(),
            follow_up,
        }
    }

    #[must_use]
    pub fn scan_lock_key(owner_hash: &str) -> String {
        format!("portal_notification_scan_{owner_hash}")
    }

    #[must_use]
    pub fn follow_up_key(session_token: &str) -> String {
        format!("portal_notification_follow_up_{session_token}")
    }
}

#[job(
    name = "wecic::jobs::ScanPortalNotificationsJob",
    queue = "default",
    timeout = 300.seconds()
)]
impl ScanPortalNotificationsJob {
    async fn handle(self, config: Section<PortalConfig>) -> laravel::Result<()> {
        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(&self.session_token).await? else {
            return Ok(());
        };
        if !session.is_active || session.is_offline {
            return Ok(());
        }

        let owner_hash = owner_hash_for_username(&session.username, &config);
        let lock_ttl = config.realtime.notifications.scan_lock_ttl.max(300);
        let lock = cache::lock(
            &Self::scan_lock_key(&owner_hash),
            SignedDuration::from_secs(i64::try_from(lock_ttl).unwrap_or(300)),
        )?;
        if !lock.acquire().await? {
            return Ok(());
        }

        let result = async {
            let actions = archived_action_center(&owner_hash, &config).await?;
            let dashboard = latest_trusted_archive_snapshot(&owner_hash, "dashboard").await?;
            let now = laravel::now().timestamp();

            let mut payloads = deadline_reminders(&actions.items);
            let classes = dashboard
                .as_ref()
                .and_then(|snap| snap.data.as_ref())
                .and_then(|data| data["classes_today"].as_array())
                .cloned()
                .unwrap_or_default();

            let tz = TimeZone::get("Asia/Jakarta").unwrap_or(TimeZone::UTC);
            let zoned = now.to_zoned_datetime(tz);

            if !classes.is_empty() {
                payloads.extend(attendance_reminders(&classes));
            }

            store_and_dispatch_notifications(&owner_hash, &payloads).await?;

            let plan = follow_up(&config, &zoned, &classes);
            let follow_up_secs = i64::try_from(plan.delay.as_secs()).unwrap_or(60);
            let lock_secs = i64::try_from(plan.lock_ttl.as_secs()).unwrap_or(960);

            if cache::add(
                &Self::follow_up_key(&self.session_token),
                true,
                SignedDuration::from_secs(lock_secs),
            )
            .await?
            {
                Self::new(self.session_token.clone(), true)
                    .dispatch()
                    .delay(SignedDuration::from_secs(follow_up_secs))
                    .await?;
            }

            Ok::<(), laravel::Error>(())
        }
        .await;

        let _ = lock.release().await;
        result
    }

    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        let _ = error;
        Self::new(self.session_token, true)
            .dispatch()
            .delay(300.seconds())
            .await?;
        Ok(())
    }
}
