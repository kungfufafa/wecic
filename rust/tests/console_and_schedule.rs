#![cfg(feature = "sqlite")]

use std::collections::BTreeMap;

use app::config::portal::PortalConfig;
use app::console::{CapturePortalFixturesCommand, MeetingSpec, map_legacy_queue_name};
use app::jobs::{
    OperationState, QUEUE_BACKGROUND, QUEUE_DEFAULT, QUEUE_SESSIONS, SendAwayRemindersJob,
    SendPortalOutboxJob, SyncPortalArchiveJob, get_operation_state, record_operation_state,
};
use app::models::{
    PersonalAccessToken, PortalMobileSession, PortalNotification, PortalOfflineAccount,
    PortalOutboxItem, PortalPushToken,
};
use laravel::Application;
use laravel::cache;
use laravel::db;
use laravel::queue::fake;
use laravel::testing::MakesConsoleRequests;
use laravel::time::{Dates, SignedDuration, ToSpan};
use serde_json::json;

fn configure() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("DB_CONNECTION", "sqlite"),
        ("DATABASE_URL", "sqlite::memory:"),
        (
            "APP_KEY",
            "base64:AQIDBAUGBwgJCgsMDQ4FBgcICQoLDA0ODxAREhMUFRY=",
        ),
        ("APP_CIPHER", "AES-256-CBC"),
    ])
}

fn test_app() -> Application {
    configure().refresh_database().create()
}

#[laravel::test(app = test_app)]
async fn schedule_list_registers_all_6_scheduled_tasks(app: Application) -> laravel::Result<()> {
    let result = app.command("schedule:list").await;
    result
        .assert_successful()
        .assert_output_contains("horizon:snapshot")
        .assert_output_contains("model:prune")
        .assert_output_contains("portal:recover-uploads")
        .assert_output_contains("portal:send-outbox")
        .assert_output_contains("portal:remind-away")
        .assert_output_contains("portal:sync-archives");
    Ok(())
}

#[laravel::test(app = test_app)]
async fn horizon_snapshot_command_records_cache_snapshot(app: Application) -> laravel::Result<()> {
    app.command("horizon:snapshot")
        .await
        .assert_successful()
        .assert_error_output_contains("Recorded queue metrics snapshot");

    let snap: Option<serde_json::Value> = cache::get("horizon:last_snapshot").await?;
    let snap = snap.expect("snapshot stored in cache");
    assert_eq!(
        snap["queues"],
        json!([QUEUE_SESSIONS, QUEUE_DEFAULT, QUEUE_BACKGROUND])
    );
    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_endpoints_command_lists_filters_and_inspects(
    app: Application,
) -> laravel::Result<()> {
    app.command("portal:endpoints")
        .await
        .assert_successful()
        .assert_output_contains("exam_list");

    app.command("portal:endpoints --key exam_list")
        .await
        .assert_successful()
        .assert_error_output_contains("Endpoint: exam_list")
        .assert_output_contains("Method:");

    app.command("portal:endpoints --category core")
        .await
        .assert_successful();

    app.command("portal:endpoints --key does_not_exist")
        .await
        .assert_failed()
        .assert_error_output_contains("Unknown endpoint key");

    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_remind_away_dispatches_one_job_per_distinct_owner(
    app: Application,
) -> laravel::Result<()> {
    let queue = fake();

    PortalPushToken::factory()
        .for_owner("student_a")
        .create()
        .token("ExponentPushToken[1111111111111111]")
        .await?;
    PortalPushToken::factory()
        .for_owner("student_a")
        .create()
        .token("ExponentPushToken[2222222222222222]")
        .await?;
    PortalPushToken::factory()
        .for_owner("student_b")
        .create()
        .token("ExponentPushToken[3333333333333333]")
        .await?;

    app.command("portal:remind-away")
        .await
        .assert_successful()
        .assert_error_output_contains("2 student(s)");

    queue.assert_pushed_times::<SendAwayRemindersJob>(2);
    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_sync_archives_dispatches_due_accounts_and_respects_limit(
    app: Application,
) -> laravel::Result<()> {
    let queue = fake();
    let now = laravel::now().timestamp();
    let old_sync = laravel::now().minus(3.hours()).timestamp();

    PortalOfflineAccount::create()
        .owner_hash("student_due_1")
        .password_hash("hash1")
        .credentials(json!({"username": "u1", "password": "p1"}))
        .background_sync_enabled_at(now)
        .last_online_login_at(now)
        .last_background_sync_at(old_sync)
        .await?;
    PortalOfflineAccount::create()
        .owner_hash("student_due_2")
        .password_hash("hash2")
        .credentials(json!({"username": "u2", "password": "p2"}))
        .background_sync_enabled_at(now)
        .last_online_login_at(now)
        .await?;
    PortalOfflineAccount::create()
        .owner_hash("student_recent")
        .password_hash("hash3")
        .credentials(json!({"username": "u3", "password": "p3"}))
        .background_sync_enabled_at(now)
        .last_online_login_at(now)
        .last_background_sync_at(now)
        .await?;

    app.command("portal:sync-archives --limit 1")
        .await
        .assert_successful()
        .assert_error_output_contains("1 account(s)");

    queue.assert_pushed_times::<SyncPortalArchiveJob>(1);
    queue.assert_pushed_where::<SyncPortalArchiveJob>(|p| p.queue() == QUEUE_BACKGROUND);
    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_send_outbox_expires_recovers_and_dispatches(
    app: Application,
) -> laravel::Result<()> {
    let queue = fake();
    let owner = "student_outbox_cmd";
    let now = laravel::now().timestamp();

    let account = PortalOfflineAccount::create()
        .owner_hash(owner)
        .password_hash("hash")
        .credentials(json!({"username": "u", "password": "p"}))
        .background_sync_enabled_at(now)
        .last_online_login_at(now)
        .await?;

    let sending = PortalOutboxItem::factory()
        .for_owner(owner)
        .attendance(1, 2, Some(1), "12345678")
        .sending()
        .create()
        .await?;

    let expired = PortalOutboxItem::factory()
        .for_owner(owner)
        .exam_upload(9)
        .due_at(laravel::now().minus(10.minutes()).timestamp())
        .create()
        .await?;

    let valid = PortalOutboxItem::factory()
        .for_owner(owner)
        .due_at(laravel::now().plus(2.hours()).timestamp())
        .create()
        .await?;

    app.command("portal:send-outbox")
        .await
        .assert_successful()
        .assert_error_output_contains("expired=1, recovered=1, dispatched=1");

    assert_eq!(
        PortalOutboxItem::find(sending.id).await?.unwrap().status,
        PortalOutboxItem::STATUS_UNVERIFIED
    );
    assert_eq!(
        PortalOutboxItem::find(expired.id).await?.unwrap().status,
        PortalOutboxItem::STATUS_EXPIRED
    );
    assert_eq!(
        PortalOutboxItem::find(valid.id).await?.unwrap().status,
        PortalOutboxItem::STATUS_QUEUED
    );
    queue.assert_pushed_where::<SendPortalOutboxJob>(|p| p.job().account_id == account.id);

    // Second run within 900s rate-limit window must not dispatch a duplicate sender.
    app.command("portal:send-outbox")
        .await
        .assert_successful()
        .assert_error_output_contains("dispatched=0");

    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_move_old_queue_jobs_migrates_legacy_queues(
    app: Application,
) -> laravel::Result<()> {
    assert_eq!(map_legacy_queue_name("campus-sessions"), QUEUE_SESSIONS);
    assert_eq!(map_legacy_queue_name("campus-background"), QUEUE_BACKGROUND);
    assert_eq!(map_legacy_queue_name("campus-uploads"), QUEUE_DEFAULT);
    assert_eq!(map_legacy_queue_name("campus-refresh"), QUEUE_DEFAULT);
    assert_eq!(map_legacy_queue_name("campus-notifications"), QUEUE_DEFAULT);

    let now = laravel::now().timestamp().as_second();
    db::query!(
        "INSERT INTO jobs (queue, payload, attempts, reserved_at, available_at, created_at) \
         VALUES ('campus-sessions', '{{}}', 0, NULL, {now}, {now}), \
                ('campus-background', '{{}}', 0, NULL, {now}, {now}), \
                ('campus-uploads', '{{}}', 0, NULL, {now}, {now})"
    )
    .insert()
    .await?;

    db::query!(
        "INSERT INTO failed_jobs (uuid, connection, queue, payload, exception) \
         VALUES ('11111111-1111-1111-1111-111111111111', 'database', 'campus-sessions', '{{}}', 'err')"
    )
    .insert()
    .await?;

    app.command("portal:move-old-queue-jobs")
        .await
        .assert_successful()
        .assert_error_output_contains("Moved 3 queued job(s) and updated 1 failed job record(s)");

    let rows = db::query!("SELECT queue FROM jobs ORDER BY id ASC")
        .select()
        .await?;
    let queues: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String>("queue").unwrap())
        .collect();
    assert_eq!(queues, vec!["sessions", "background", "default"]);

    let failed = db::query!(
        "SELECT connection, queue FROM failed_jobs WHERE uuid = '11111111-1111-1111-1111-111111111111'"
    )
    .select()
    .await?;
    assert_eq!(failed[0].try_get::<String>("connection")?, "redis");
    assert_eq!(failed[0].try_get::<String>("queue")?, "sessions");

    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_recover_uploads_settles_abandoned_operations_and_deletes_stale_files(
    app: Application,
) -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let stale_path = dir.path().join("op-stale-1.pdf");
    std::fs::write(&stale_path, b"stale upload")?;

    let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    filetime_set_mtime(&stale_path, old_time)?;

    let config = PortalConfig::from_env(&laravel::config::Env::default());
    let lock = cache::lock("upload_lock:stale:1", SignedDuration::from_secs(300))?;
    assert!(lock.acquire().await?);
    let owner = lock.owner().to_owned();

    record_operation_state(
        &config,
        "op-stale-1",
        "student_recover",
        "exam_upload",
        OperationState::STATUS_RUNNING,
        "uploading",
        "Mengunggah...",
        BTreeMap::from([
            ("target_lock_key".to_owned(), json!("upload_lock:stale:1")),
            ("target_lock_owner".to_owned(), json!(owner)),
        ]),
    )
    .await?;

    // SAFETY: test runs with unique tempdir path.
    unsafe {
        std::env::set_var("PORTAL_UPLOADS_DIR", dir.path());
    }
    let result = app.command("portal:recover-uploads").await;
    unsafe {
        std::env::remove_var("PORTAL_UPLOADS_DIR");
    }

    result
        .assert_successful()
        .assert_error_output_contains("settled=1, deleted=1, failed=0");

    assert!(!stale_path.exists());
    let settled = get_operation_state("op-stale-1").await?.unwrap();
    assert_eq!(settled.status, OperationState::STATUS_UNVERIFIED);
    assert!(
        cache::lock("upload_lock:stale:1", SignedDuration::from_secs(60))?
            .acquire()
            .await?
    );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_rekey_announcement_notifications_runs_cleanly(
    app: Application,
) -> laravel::Result<()> {
    app.command("portal:rekey-announcement-notifications --owner student_none")
        .await
        .assert_successful()
        .assert_error_output_contains("Re-keyed 0 announcement notification(s) across 1 owner(s)");
    Ok(())
}

#[laravel::test(app = test_app)]
async fn portal_capture_fixtures_validates_options_and_parses_html(
    app: Application,
) -> laravel::Result<()> {
    app.command("portal:capture-fixtures")
        .await
        .assert_failed()
        .assert_error_output_contains("--session=");

    app.command("portal:capture-fixtures --session tok --meeting bad")
        .await
        .assert_failed()
        .assert_error_output_contains("--meeting=bad");

    app.command("portal:capture-fixtures --session tok --exam abc")
        .await
        .assert_failed()
        .assert_error_output_contains("--exam=abc");

    let meetings = CapturePortalFixturesCommand::parse_meetings(&[
        "101:202".to_owned(),
        "003:004:05".to_owned(),
    ])
    .unwrap();
    assert_eq!(
        meetings,
        vec![
            MeetingSpec {
                meeting_id: "101".to_owned(),
                courses_id: "202".to_owned(),
                pertemuan: None,
            },
            MeetingSpec {
                meeting_id: "3".to_owned(),
                courses_id: "4".to_owned(),
                pertemuan: Some("5".to_owned()),
            },
        ]
    );

    let html = r#"<a href="index.php?act=send&id=101&courses_id=202&pertemuan=07">Upload</a>"#;
    assert_eq!(
        CapturePortalFixturesCommand::assignment_meeting_number(html, "101").as_deref(),
        Some("7")
    );

    let dir = tempfile::tempdir()?;
    let mut captured = BTreeMap::new();
    captured.insert(
        "exam_list.html".to_owned(),
        (
            "Exam list (act=ujian)".to_owned(),
            "2026-12-20T00:00:00Z".to_owned(),
        ),
    );
    CapturePortalFixturesCommand::write_readme(dir.path(), &captured)?;
    let readme = std::fs::read_to_string(dir.path().join("README.md"))?;
    assert!(readme.contains("| `exam_list.html` | Exam list (act=ujian) |"));

    Ok(())
}

#[laravel::test(app = test_app)]
async fn model_prune_prunes_all_five_models_and_supports_pretend(
    app: Application,
) -> laravel::Result<()> {
    let now = laravel::now();
    let old_100d = now.minus(100.days()).timestamp();
    let old_45d = now.minus(45.days()).timestamp();
    let fresh = now.timestamp();

    // 1. PortalNotification: old deleted, fresh kept.
    let old_notif = PortalNotification::factory()
        .for_owner("student_prune")
        .create()
        .created_at(old_100d)
        .await?;
    let fresh_notif = PortalNotification::factory()
        .for_owner("student_prune")
        .create()
        .created_at(fresh)
        .await?;

    // 2. PortalOfflineAccount:
    //    - expired without opt-in -> deleted
    //    - expired with opt-in -> scrubbed (row kept, secrets cleared)
    //    - fresh with rejected credentials -> credentials scrubbed
    let expired_no_optin = PortalOfflineAccount::create()
        .owner_hash("student_prune_del")
        .password_hash("secret")
        .last_online_login_at(old_45d)
        .await?;
    let expired_optin = PortalOfflineAccount::create()
        .owner_hash("student_prune_optin")
        .password_hash("secret")
        .credentials(json!({"username": "u", "password": "p"}))
        .background_sync_enabled_at(old_45d)
        .last_online_login_at(old_45d)
        .await?;
    let rejected_fresh = PortalOfflineAccount::create()
        .owner_hash("student_prune_rej")
        .password_hash("secret")
        .credentials(json!({"username": "u", "password": "p"}))
        .credentials_rejected_at(fresh)
        .last_online_login_at(fresh)
        .await?;

    // 3. PortalMobileSession: expired session deleted, push token detached.
    let expired_mobile = PortalMobileSession::factory().create().await?;
    let linked_push = PortalPushToken::factory()
        .for_owner("student_prune")
        .create()
        .token("ExponentPushToken[cccccccccccccccc]")
        .mobile_session(&expired_mobile)
        .updated_at(fresh)
        .await?;

    // 4. PortalPushToken: old deleted, fresh kept.
    let old_push = PortalPushToken::factory()
        .for_owner("student_prune")
        .create()
        .token("ExponentPushToken[dddddddddddddddd]")
        .updated_at(old_100d)
        .await?;

    // 5. PortalOutboxItem: old settled deleted (+ file), old queued NEVER deleted.
    let dir = tempfile::tempdir()?;
    let settled_file = dir.path().join("settled.pdf");
    std::fs::write(&settled_file, b"old settled")?;
    let old_settled = PortalOutboxItem::factory()
        .for_owner("student_prune")
        .sent()
        .create()
        .file_path(settled_file.to_string_lossy().as_ref())
        .updated_at(old_45d)
        .await?;
    let old_queued = PortalOutboxItem::factory()
        .for_owner("student_prune")
        .create()
        .updated_at(old_45d)
        .await?;

    // Unknown model fails cleanly.
    app.command("model:prune --model NotAModel")
        .await
        .assert_failed()
        .assert_error_output_contains("Unknown prunable model");

    // Pretend reports counts without deleting anything.
    app.command("model:prune --pretend")
        .await
        .assert_successful()
        .assert_error_output_contains("Would prune 7 record(s)");
    assert!(PortalNotification::find(old_notif.id).await?.is_some());

    // Actual prune executes all 5 models.
    app.command("model:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Pruned 7 record(s)");

    assert!(PortalNotification::find(old_notif.id).await?.is_none());
    assert!(PortalNotification::find(fresh_notif.id).await?.is_some());

    assert!(
        PortalOfflineAccount::find(expired_no_optin.id)
            .await?
            .is_none()
    );
    let optin_after = PortalOfflineAccount::find(expired_optin.id).await?.unwrap();
    assert!(optin_after.password_hash.is_empty());
    assert!(optin_after.credentials.is_none());
    assert!(optin_after.background_sync_enabled_at.is_some());
    let rej_after = PortalOfflineAccount::find(rejected_fresh.id)
        .await?
        .unwrap();
    assert!(rej_after.credentials.is_none());

    assert!(
        PortalMobileSession::find(expired_mobile.id)
            .await?
            .is_none()
    );
    assert_eq!(
        PersonalAccessToken::query()
            .filter(PersonalAccessToken::tokenable_id.eq(expired_mobile.id))
            .count()
            .await?,
        0
    );
    let push_after = PortalPushToken::find(linked_push.id).await?.unwrap();
    assert!(push_after.portal_mobile_session_id.is_none());
    assert!(PortalPushToken::find(old_push.id).await?.is_none());

    assert!(PortalOutboxItem::find(old_settled.id).await?.is_none());
    assert!(!settled_file.exists());
    assert!(PortalOutboxItem::find(old_queued.id).await?.is_some());

    Ok(())
}

fn filetime_set_mtime(path: &std::path::Path, time: std::time::SystemTime) -> std::io::Result<()> {
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_modified(time)
}
