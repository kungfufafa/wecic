#![cfg(feature = "sqlite")]

use app::config::services::ServicesConfig;
use app::models::{PortalMobileSession, PortalNotification};
use app::notifications::persistence::{devices, feed, push};
use app::notifications::{ExpoPush, NotificationPayload, PushError, Rekey, Urgency};
use laravel::http::client;
use laravel::time::Timestamp;
use laravel::{Application, db};
use serde_json::{Value, json};

const SEND_URL: &str = "https://expo.example.test/push/send";
const RECEIPT_URL: &str = "https://expo.example.test/push/getReceipts";
const SEND_GONE: &str = "ExpoPushToken[send-gone]";
const RECEIPT_GONE: &str = "ExponentPushToken[receipt-gone]";
const WORKING: &str = "ExpoPushToken[still-working]";
const OTHER: &str = "ExpoPushToken[other-owner]";

fn app() -> Application {
    app::testing::configure()
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .refresh_database()
        .create()
}

fn channel(app: &Application) -> ExpoPush {
    let mut services = app.config().section::<ServicesConfig>().clone();
    services.expo.push_url = SEND_URL.into();
    ExpoPush::new(&services)
}

fn notification(key: &str) -> NotificationPayload {
    NotificationPayload {
        kind: "assignment_due".into(),
        dataset: Some("assignments".into()),
        record_key: Some("old-record".into()),
        dedupe_key: key.into(),
        title: format!("Assignment {key}"),
        body: Some("Due today".into()),
        url: Some("/meeting/1".into()),
        urgency: Urgency::Critical,
    }
}

#[laravel::test(app = app)]
async fn stores_dedupes_paginates_and_marks_read_per_owner(
    _app: Application,
) -> laravel::Result<()> {
    assert!(feed::store_notifications("owner", &[]).await?.is_empty());
    assert_eq!(feed::unread_count("owner").await?, 0);
    let empty = feed::latest("owner", 10, false, None).await?;
    assert!(empty.items.is_empty());
    assert!(!empty.has_more);
    let initial = feed::store_notifications(
        "owner",
        &[
            notification("first"),
            notification("second"),
            notification("third"),
        ],
    )
    .await?;
    let duplicate = NotificationPayload {
        title: "Replacement".into(),
        ..notification("first")
    };
    assert!(
        feed::store_notifications("owner", &[duplicate])
            .await?
            .is_empty()
    );
    let foreign = feed::store_notifications("other", &[notification("first")]).await?;
    let [first, second, third] = initial.as_slice() else {
        panic!("expected three notifications")
    };
    assert!(first.created_at.is_some());
    assert_eq!(
        PortalNotification::find(first.id).await?.unwrap().title,
        "Assignment first"
    );
    assert_eq!(feed::unread_count("owner").await?, 3);
    assert_eq!(feed::unread_count("other").await?, 1);

    let newest = feed::latest("owner", 2, false, None).await?;
    assert_eq!(
        newest.items.iter().map(|row| row.id).collect::<Vec<_>>(),
        [third.id, second.id]
    );
    assert!(newest.has_more);
    let older = feed::latest("owner", 2, false, Some(second.id)).await?;
    assert_eq!(
        older.items.iter().map(|row| row.id).collect::<Vec<_>>(),
        [first.id]
    );
    assert!(!older.has_more);

    let now: Timestamp = "2026-11-24T12:00:00Z".parse()?;
    assert_eq!(feed::mark_read("owner", Some(&[]), None, now).await?, 0);
    assert_eq!(
        feed::mark_read(
            "owner",
            Some(&[first.id, third.id, foreign[0].id]),
            Some(second.id),
            now
        )
        .await?,
        1
    );
    assert_eq!(
        PortalNotification::find(first.id).await?.unwrap().read_at,
        Some(now)
    );
    assert_eq!(
        feed::mark_read("owner", None, Some(second.id), now).await?,
        1
    );
    let unread = feed::latest("owner", 10, true, None).await?;
    assert_eq!(
        unread.items.iter().map(|row| row.id).collect::<Vec<_>>(),
        [third.id]
    );
    assert_eq!(feed::mark_read("owner", None, None, now).await?, 1);
    assert_eq!(feed::mark_read("owner", None, None, now).await?, 0);
    assert_eq!(feed::unread_count("other").await?, 1);
    Ok(())
}

#[laravel::test(app = app)]
async fn rekeys_matching_rows_preserves_dedupe_and_rejects_external_urls(
    _app: Application,
) -> laravel::Result<()> {
    let id = "é".repeat(270);
    let title = "あ".repeat(270);
    let payload = NotificationPayload {
        title: title.clone(),
        record_key: Some(id.clone()),
        ..notification("target")
    };
    let stored = feed::store_notifications(
        "owner",
        &[
            payload.clone(),
            NotificationPayload {
                kind: "other_type".into(),
                dedupe_key: "type".into(),
                url: Some("//not-my-cic.test".into()),
                ..payload.clone()
            },
            NotificationPayload {
                dataset: Some("other_dataset".into()),
                dedupe_key: "dataset".into(),
                ..payload.clone()
            },
        ],
    )
    .await?;
    let other = feed::store_notifications("other", &[payload]).await?;
    let [target, wrong_type, wrong_dataset] = stored.as_slice() else {
        panic!("expected three notifications")
    };
    let truncated: String = id.chars().take(255).collect();
    assert_eq!(target.title.chars().count(), 255);
    assert_eq!(target.record_key.as_deref(), Some(truncated.as_str()));
    assert!(wrong_type.url.is_none());
    let relink = |old_key: String, new_key: &str, url: &str| Rekey {
        dataset: "assignments".into(),
        kind: "assignment_due".into(),
        old_key,
        new_key: new_key.into(),
        url: Some(url.into()),
    };
    assert_eq!(feed::apply_rekeys("owner", &[]).await?, 0);
    assert_eq!(
        feed::apply_rekeys(
            "owner",
            &[relink(id.clone(), "current", "https://offsite.test")]
        )
        .await?,
        1
    );
    let retained = PortalNotification::find(target.id).await?.unwrap();
    assert_eq!(retained.url.as_deref(), Some("/meeting/1"));
    assert_eq!(retained.dedupe_key, target.dedupe_key);
    assert_eq!(
        feed::apply_rekeys("owner", &[relink("current".into(), "last", "/meeting/2")]).await?,
        1
    );
    let updated = PortalNotification::find(target.id).await?.unwrap();
    assert_eq!(updated.record_key.as_deref(), Some("last"));
    assert_eq!(updated.url.as_deref(), Some("/meeting/2"));
    for untouched in [wrong_type.id, wrong_dataset.id, other[0].id] {
        assert_eq!(
            PortalNotification::find(untouched)
                .await?
                .unwrap()
                .record_key
                .as_deref(),
            Some(truncated.as_str())
        );
    }
    db::query!("CREATE TRIGGER reject_rekey BEFORE UPDATE ON portal_notifications WHEN NEW.record_key = 'reject' BEGIN SELECT RAISE(ABORT, 'rekey rejected'); END").statement().await?;
    assert!(
        feed::apply_rekeys(
            "owner",
            &[
                relink("last".into(), "intermediate", "/meeting/3"),
                relink("intermediate".into(), "reject", "/meeting/4"),
            ]
        )
        .await
        .is_err()
    );
    assert_eq!(
        PortalNotification::find(target.id)
            .await?
            .unwrap()
            .record_key
            .as_deref(),
        Some("last")
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn registration_moves_device_and_prunes_only_its_owner(
    _app: Application,
) -> laravel::Result<()> {
    assert!(devices::list_tokens("owner").await?.is_empty());
    assert!(!devices::delete_token("owner", WORKING).await?);
    assert!(
        devices::register_token("owner", "not-a-token", None, None)
            .await
            .is_err()
    );
    let session = PortalMobileSession::factory().create().await?;
    let device = devices::register_token("owner", WORKING, Some("ios"), Some(session.id)).await?;
    assert_eq!(
        device.mobile_session().first().await?.unwrap().id,
        session.id
    );
    let moved = devices::register_token("other", WORKING, Some("android"), None).await?;
    assert_eq!(moved.id, device.id);
    assert_eq!(moved.platform.as_deref(), Some("android"));
    assert!(moved.portal_mobile_session_id.is_none());
    for index in 0..11 {
        devices::register_token(
            "owner",
            &format!("ExpoPushToken[new-device-{index:02}]"),
            None,
            None,
        )
        .await?;
    }
    let tokens = devices::list_tokens("owner").await?;
    assert_eq!(tokens.len(), 10);
    assert_eq!(tokens[0].token, "ExpoPushToken[new-device-01]");
    assert_eq!(devices::list_tokens("other").await?[0].token, WORKING);
    assert!(!devices::delete_token("owner", WORKING).await?);
    assert!(devices::delete_token("other", WORKING).await?);
    assert!(devices::list_tokens("other").await?.is_empty());
    Ok(())
}

#[laravel::test(app = app)]
async fn push_keeps_pending_receipts_in_db_and_removes_unregistered_tokens(
    app: Application,
) -> laravel::Result<()> {
    let expo = channel(&app);
    let http = client::fake()
        .with(SEND_URL, json!({"data":[
            {"status":"error","details":{"error":"DeviceNotRegistered"}},
            {"status":"ok","id":"gone"},
            {"status":"ok","id":"waiting"}
        ]}))
        .with(RECEIPT_URL, client::sequence()
            .push(503)
            .push(json!({"data":{"gone":{"status":"error","details":{"error":"DeviceNotRegistered"}}}}))
            .push(json!({"data":{"waiting":{"status":"ok"}}})))
        .prevent_stray_requests();
    let stored =
        feed::store_notifications("owner", &[notification("push"), notification("read")]).await?;
    let foreign = feed::store_notifications("other", &[notification("foreign")]).await?;
    let read = stored[1].id;
    assert_eq!(
        feed::mark_read("owner", Some(&[read]), None, laravel::now().timestamp()).await?,
        1
    );
    assert_eq!(
        push::send(&expo, "owner", &[stored[0].id]).await?.accepted,
        0
    );
    for token in [SEND_GONE, RECEIPT_GONE, WORKING] {
        devices::register_token("owner", token, None, None).await?;
    }
    devices::register_token("other", OTHER, None, None).await?;
    assert_eq!(push::send(&expo, "owner", &[]).await?.accepted, 0);
    assert_eq!(
        push::send(&expo, "owner", &[foreign[0].id]).await?.accepted,
        0
    );
    assert!(
        push::check_receipts(&expo, "owner")
            .await?
            .pending
            .is_empty()
    );
    assert!(http.sent().is_empty());

    let sent = push::send(&expo, "owner", &[stored[0].id, foreign[0].id, read]).await?;
    assert_eq!(sent.accepted, 2);
    assert_eq!(sent.pending.len(), 2);
    assert!(sent.unregistered.contains(SEND_GONE));
    let rows =
        db::query!("SELECT count(*) AS total FROM cache WHERE key LIKE '%portal-push-receipts:%'")
            .select_one()
            .await?
            .unwrap();
    assert_eq!(rows.try_get::<i64>("total")?, 1);
    let requests = http.sent();
    assert_eq!(
        requests[0].json::<Value>().unwrap()[1],
        json!({
            "to": RECEIPT_GONE, "title": "Assignment push", "body": "Due today", "priority": "high", "badge": 1,
            "sound":"default", "data":{"notification_id":stored[0].id,"type":"assignment_due","dataset":"assignments","url":"/meeting/1","urgency":"critical"}
        })
    );
    assert_eq!(
        requests[0]
            .json::<Value>()
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(devices::list_tokens("owner").await?.len(), 2);
    assert!(
        push::check_receipts(&expo, "other")
            .await?
            .pending
            .is_empty()
    );

    let fresh_expo = channel(&app);
    let retry = push::check_receipts(&fresh_expo, "owner").await?;
    assert!(matches!(
        retry.failure,
        Some(PushError::RetryableStatus(503))
    ));
    assert_eq!(retry.pending, sent.pending);
    let checked = push::check_receipts(&fresh_expo, "owner").await?;
    assert!(checked.unregistered.contains(RECEIPT_GONE));
    assert_eq!(checked.pending.len(), 1);
    assert_eq!(devices::list_tokens("owner").await?[0].token, WORKING);
    assert_eq!(devices::list_tokens("other").await?[0].token, OTHER);
    assert_eq!(
        push::check_receipts(&fresh_expo, "owner").await?.accepted,
        1
    );
    assert!(
        push::check_receipts(&fresh_expo, "owner")
            .await?
            .pending
            .is_empty()
    );
    let requests = http.sent();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[1].json::<Value>().unwrap(),
        json!({"ids":["gone","waiting"]})
    );
    assert_eq!(
        requests[2].json::<Value>().unwrap(),
        json!({"ids":["gone","waiting"]})
    );
    assert_eq!(
        requests[3].json::<Value>().unwrap(),
        json!({"ids":["waiting"]})
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn stale_receipt_cannot_delete_another_owners_registration(
    app: Application,
) -> laravel::Result<()> {
    let expo = channel(&app);
    let _http = client::fake()
        .with(SEND_URL, json!({"data":[{"status":"ok","id":"stale"}]}))
        .with(
            RECEIPT_URL,
            json!({"data":{"stale":{"status":"error","details":{"error":"DeviceNotRegistered"}}}}),
        )
        .prevent_stray_requests();
    let stored = feed::store_notifications("owner", &[notification("push")]).await?;
    devices::register_token("owner", WORKING, None, None).await?;
    assert_eq!(
        push::send(&expo, "owner", &[stored[0].id]).await?.accepted,
        1
    );
    devices::register_token("other", WORKING, None, None).await?;
    assert!(
        push::check_receipts(&expo, "owner")
            .await?
            .unregistered
            .contains(WORKING)
    );
    assert_eq!(devices::list_tokens("other").await?[0].token, WORKING);
    Ok(())
}
