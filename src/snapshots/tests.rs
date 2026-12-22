use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use laravel::{Application, cache, config::Env, time::Dates};
use serde_json::{Value, json};

use crate::{
    config::portal::PortalConfig,
    models::PortalOfflineAccount,
    portal::{PortalClient, PortalError, PortalSessionManager},
};

use super::*;

#[laravel::test(app = app)]
async fn shared_archive_disk_writes_the_php_blob_layout(_app: Application) -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let shared = crate::testing::configure()
        .with_envs([("PORTAL_SHARED_PRIVATE_ROOT", root.path().to_str().unwrap())])
        .create();
    shared
        .scope(async || {
            let portal = laravel::config();
            let name = &portal.section::<PortalConfig>().archive.files.disk;
            let digest = "a7".repeat(32);
            let path = blob_path(&digest).unwrap();
            laravel::storage::disk(name)?
                .put(&path, b"%PDF-shared".as_slice())
                .await?;
            assert_eq!(
                std::fs::read(root.path().join("portal-archive").join("a7").join(digest))?,
                b"%PDF-shared"
            );
            Ok(())
        })
        .await
}

#[laravel::test(app = app)]
async fn shared_archive_reads_and_erases_blobs_from_the_legacy_volume(
    _app: Application,
) -> laravel::Result<()> {
    let root = tempfile::tempdir()?;
    let shared = crate::testing::configure()
        .with_envs([
            ("PORTAL_SHARED_PRIVATE_ROOT", root.path().to_str().unwrap()),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .refresh_database()
        .create();
    shared
        .scope(async || {
            let legacy = laravel::storage::fake("local")?;
            let hash = "ab".repeat(32);
            let path = blob_path(&hash).unwrap();
            legacy.put(&path, b"%PDF-legacy".as_slice()).await?;
            let owner = "student_legacy";
            let id = laravel::db::table("portal_archived_files")
                .insert_get_id(
                    laravel::db::values! {
                        "owner_hash": owner, "kind": "modul", "sha256": hash,
                        "source_url": "https://portal.invalid/legacy.pdf", "filename": "legacy.pdf",
                        "mime": "application/pdf", "size": 11, "archived_at": laravel::now().timestamp(),
                    },
                    "id",
                )
                .await?;
            let portal = laravel::config();
            let store = ArchivedFileStore::new(portal.section::<PortalConfig>().archive.files.clone());
            assert_eq!(store.contents(owner, id).await?.as_deref(), Some(b"%PDF-legacy".as_slice()));
            assert!(!root.path().join(&path).exists());
            assert_eq!(store.delete_owner(owner).await?, 1);
            assert!(!legacy.exists(&path).await?);
            Ok(())
        })
        .await
}

fn app() -> Application {
    crate::testing::configure()
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            (
                "APP_KEY",
                "base64:AQIDBAUGBwgJCgsMDQ4FBgcICQoLDA0ODxAREhMUFRY=",
            ),
            ("APP_CIPHER", "AES-256-CBC"),
        ])
        .refresh_database()
        .create()
}

fn config() -> PortalConfig {
    let mut config = PortalConfig::from_env(&Env::default());
    config.archive.enabled = true;
    config.archive.offline_login = true;
    config.background_sync.enabled = true;
    config.background_sync.courses.enabled = false;
    config.archive.owner_key = Some("test-owner-key".into());
    config.sync.force_cooldown = 0;
    config.demo = false;
    config
}

fn access(owner: &str, offline: bool) -> DatasetAccess {
    DatasetAccess {
        token: "fixture-session".into(),
        owner: owner.into(),
        offline,
    }
}

fn profile(name: &str) -> Value {
    json!({"personal_data": {"nim": "202301001", "nama": name}, "extracted_at": "volatile"})
}

#[laravel::test(app = app)]
async fn semester_t_credits_count_once_and_only_towards_credit_progress(_app: Application) {
    use super::builder::{conversion_credits, conversion_ids, credit_progress};
    let advising = json!({"krs_history": [
        {"semester": "1", "krs_id": 1}, {"semester": "T", "krs_id": "2"},
        {"semester": "T", "krs_id": 2}, {"semester": "T", "krs_id": 3},
    ]});
    assert_eq!(conversion_ids(&advising), [2, 3]);
    let courses = json!([
        {"code": "CS001", "name": "Graded already", "sks": 2},
        {"code": "CS002", "name": "Transferred", "sks": 3},
        {"code": "cs002", "name": "Duplicate", "sks": 3},
    ]);
    let credits = conversion_credits(entries(&courses), &[&json!({"code": "CS001"})]);
    assert_eq!(credits["sks"], 3);
    assert_eq!(credits["course_count"], 1);
    assert_eq!(credits["already_graded_codes"], json!(["CS001"]));
    let official = json!({"ipk": 3.5, "sks_total": 120, "sks_remaining": 24});
    assert_eq!(credit_progress(Some(&official), 119, 3, 144), (123, 21));
    assert_eq!(credit_progress(None, 119, 3, 144), (122, 22));
}

#[laravel::test(app = app)]
async fn exam_fallback_never_grants_upload_or_uses_an_ambiguous_class(_app: Application) {
    use super::builder::apply_exam_fallback;
    let class = |id, code, name| {
        json!({"course_info": {"code": code, "name": name},
        "join_link": {"params": {"id": id, "course_id": id, "dosen_id": 9}},
        "schedule": {"day": "Senin", "formatted_time": "09:00"}})
    };
    let classes = [
        class(1, "SI043020", "Machine Learning"),
        class(2, "SI043021", "Machine Learning"),
    ];
    let fallback = apply_exam_fallback(Vec::new(), &classes);
    assert_eq!(fallback[0]["schedule"], "Senin 09:00");
    assert_eq!(fallback[0]["can_upload"], false);
    let merged = apply_exam_fallback(
        vec![
            json!({"id": null, "course_name": "SI043020Machine Learning", "can_upload": true}),
            json!({"id": null, "course_name": "Machine Learning"}),
            json!({"id": 99, "course_code": "SI043021", "can_upload": true}),
        ],
        &classes,
    );
    assert_eq!(merged[0]["id"], 1);
    assert_eq!(merged[0]["can_upload"], false);
    assert_eq!(merged[0]["source"], "exam_list_with_class_id");
    assert!(merged[1]["id"].is_null());
    assert_eq!(merged[2]["id"], 99);
    assert_eq!(merged[2]["can_upload"], true);
}

#[laravel::test(app = app)]
async fn unpublished_attendance_uses_latest_material_for_display_only(_app: Application) {
    use super::builder::{attendance_reference, select_attendance_material};
    let materials = [
        json!({"title": "Latest", "date": "10 November 2026", "meeting_number": 3}),
        json!({"title": "Earlier", "date": "3 November 2026", "meeting_number": 2}),
    ];
    let (index, today) = select_attendance_material(&materials, "2026-11-17").unwrap();
    assert_eq!(index, 0);
    let (reference, reliable) = attendance_reference(&materials[index], 3, today);
    assert_eq!(reference["title"], "Latest");
    assert_eq!(reference["is_today"], false);
    assert!(!reliable);
    assert_eq!(
        select_attendance_material(&materials, "2026-11-03"),
        Some((1, true))
    );
}

#[laravel::test(app = app)]
async fn diff_does_not_misattribute_a_keyless_removal_to_the_changed_row(_app: Application) {
    let before = json!({"rows": [
        {"label": "Removed", "value": "old"},
        {"label": "Kept", "value": "before"},
        {"label": "Anchor", "value": "unchanged"}
    ]});
    let after = json!({"rows": [
        {"label": "Kept", "value": "after"},
        {"label": "Anchor", "value": "unchanged"}
    ]});
    let diff = compare(&config(), None, &before, &after, None);
    assert_eq!(diff.total, 3);
    assert!(
        diff.changes
            .iter()
            .any(|change| change.path == "rows[0].label"
                && change.before.as_deref() == Some("Removed")
                && change.after.is_none())
    );
    assert!(
        diff.changes
            .iter()
            .any(|change| change.path == "rows[1].value"
                && change.before.as_deref() == Some("before")
                && change.after.as_deref() == Some("after"))
    );
}

#[laravel::test(app = app)]
async fn offline_login_adopts_the_old_owner_account_and_archive(_app: Application) {
    let mut config = config();
    let old_secret = config.archive.owner_key.clone().unwrap();
    let sessions = PortalSessionManager::new(PortalClient::new(config.clone()).unwrap());
    let old = OfflineAccess::new(config.clone(), sessions.clone(), None);
    let username = "202301001";
    let old_owner = old.owner_for_username(username);
    old.remember(username, "test-password", json!({"nim": username}), None)
        .await
        .unwrap();
    let key = DatasetKey::unparameterized("profile");
    let archive = DataArchive::new(config.clone());
    archive
        .record(
            &old_owner,
            &key,
            profile("Archived Student"),
            laravel::now().timestamp(),
        )
        .await
        .unwrap();
    config.archive.previous_owner_keys = vec![old_secret];
    config.archive.owner_key = Some("rotated-test-owner-key".into());
    let rotated = OfflineAccess::new(config, sessions, None);
    let current = rotated.owner_for_username(username);
    let OfflineLogin::Authenticated { session_token, .. } =
        rotated.login(username, "test-password").await.unwrap()
    else {
        panic!("old account did not migrate");
    };
    assert_eq!(
        rotated.access(&session_token).await.unwrap().owner(),
        current
    );
    assert!(old.find(&old_owner).await.unwrap().is_none());
    assert!(archive.restore(&old_owner, &key).await.unwrap().is_none());
    assert_eq!(
        archive.restore(&current, &key).await.unwrap().unwrap().data,
        profile("Archived Student")
    );
}

#[derive(Default)]
struct Builder {
    calls: AtomicUsize,
    fail: AtomicBool,
    datasets: Mutex<Vec<String>>,
}

impl DatasetBuilder for &Builder {
    async fn build(
        &self,
        _token: &str,
        _owner: &str,
        key: &DatasetKey,
        _previous: Option<&Value>,
        force: bool,
    ) -> Result<Value> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.datasets.lock().unwrap().push(key.dataset.clone());
        if self.fail.load(Ordering::Relaxed) || key.dataset == "payments" {
            return Err(PortalError::Connection.into());
        }
        let mut data = profile("Example Student");
        data["_sync"] = json!({"data_origin": if force { "upstream" } else { "server_cache" }});
        Ok(data)
    }
}

#[laravel::test(app = app)]
async fn builds_snapshots_once_and_serves_last_good_data_after_failure(_app: Application) {
    let builder = Builder::default();
    let repo = DatasetRepository::new(config(), &builder);
    let access = access("student_primary", false);
    let key = DatasetKey::unparameterized("profile");
    let created = repo.read(&access, &key, false).await.unwrap();
    assert_eq!(created.meta["data_origin"], "server_cache");
    assert_eq!(created.data.as_ref(), Some(&profile("Example Student")));
    assert_eq!(
        repo.read(&access, &key, false).await.unwrap().meta["data_origin"],
        "snapshot"
    );
    assert_eq!(builder.calls.load(Ordering::Relaxed), 1);
    builder.fail.store(true, Ordering::Relaxed);
    let failed = repo.read(&access, &key, true).await.unwrap();
    assert_eq!(failed.meta["status"], "failed");
    assert_eq!(failed.meta["error"], "sync_failed");
    assert_eq!(failed.data, created.data);
    assert!(
        repo.snapshots
            .get("student_unrelated", &key)
            .await
            .unwrap()
            .is_none()
    );
}

#[laravel::test(app = app)]
async fn archives_php_compatible_parameter_groups_and_prunes_old_versions(_app: Application) {
    let mut config = config();
    config.archive.max_versions = 2;
    let archive = DataArchive::new(config);
    let key = DatasetKey::new(
        "meeting_detail",
        json!({"meeting_id":42,"courses_id":"654","blank":""})
            .as_object()
            .unwrap()
            .clone(),
    );
    assert_eq!(key.params_hash(), "cca14a1878bf447f42990d6c1512afbb");
    assert_eq!(
        DatasetKey::unparameterized("classes").params_hash(),
        "d751713988987e9331980363e24189ce"
    );
    let owner = "student_archived";
    for (date, topic) in [
        ("2026-01-01T00:00:00Z", "First"),
        ("2026-01-02T00:00:00Z", "Second"),
        ("2026-01-03T00:00:00Z", "Third"),
        ("2026-01-04T00:00:00Z", "Third"),
    ] {
        let data = if date == "2026-01-04T00:00:00Z" {
            json!({"materials": {"main_topic": topic}, "extracted_at": date, "found": true})
        } else {
            json!({"found": true, "materials": {"main_topic": topic}, "extracted_at": date})
        };
        archive
            .record(owner, &key, data, date.parse().unwrap())
            .await
            .unwrap();
    }
    let versions = archive
        .versions(owner, "meeting_detail", Some(&key.params_hash()))
        .await
        .unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].seen_count, 2);
    assert_eq!(versions[0].subject.as_deref(), Some("Third"));
    assert_eq!(
        archive
            .baseline(&versions[0])
            .await
            .unwrap()
            .unwrap()
            .subject
            .as_deref(),
        Some("Second")
    );
    assert!(
        archive
            .restore("student_other", &key)
            .await
            .unwrap()
            .is_none()
    );
}

#[laravel::test(app = app)]
async fn integrity_holds_back_trusted_data_and_supports_user_resolution(_app: Application) {
    let config = config();
    let archive = DataArchive::new(config.clone());
    let snapshots = SnapshotStore::new(config.sync.snapshot_retention);
    let key = DatasetKey::unparameterized("profile");
    let owner = "student_integrity";
    archive
        .record(
            owner,
            &key,
            profile("Former Name"),
            "2026-01-01T00:00:00Z".parse().unwrap(),
        )
        .await
        .unwrap();
    let held = archive
        .record(
            owner,
            &key,
            profile("Updated Name"),
            "2026-01-02T00:00:00Z".parse().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(held.data, profile("Former Name"));
    let integrity = held.integrity.unwrap();
    assert_eq!(integrity["status"], "suspect");
    let suspect = integrity["version_id"].as_i64().unwrap();
    assert!(
        archive
            .resolve(&snapshots, "student_other", suspect, true)
            .await
            .unwrap()
            .is_none()
    );
    archive
        .resolve(&snapshots, owner, suspect, false)
        .await
        .unwrap();
    assert_eq!(
        archive
            .restore(owner, &key)
            .await
            .unwrap()
            .unwrap()
            .integrity
            .unwrap()["status"],
        "rejected"
    );
    archive
        .resolve(&snapshots, owner, suspect, true)
        .await
        .unwrap();
    assert_eq!(
        snapshots.get(owner, &key).await.unwrap().unwrap().data,
        profile("Updated Name")
    );
}

#[laravel::test(app = app)]
async fn diffs_align_shifted_rows_and_ignore_volatile_metadata(_app: Application) {
    let config = config();
    let old = json!({"semesters": [{"label": "Semester 1", "courses": [{"code":"A", "grade":"B"}]}], "extracted_at": "yesterday"});
    let new = json!({"semesters": [{"label": "Semester 1", "courses": [{"code":"X", "grade":"B"}, {"code":"A", "grade":"A"}]}], "extracted_at": "today"});
    let difference = compare(&config, Some("grades"), &old, &new, None);
    assert_eq!(difference.total, 3);
    assert!(
        difference
            .changes
            .iter()
            .any(|change| change.path == "semesters[0].courses[0].grade"
                && change.before.as_deref() == Some("B")
                && change.after.as_deref() == Some("A"))
    );
    let limited = compare(&config, Some("grades"), &old, &new, Some(1));
    assert_eq!(limited.changes.len(), 1);
    assert!(limited.truncated);
}

#[laravel::test(app = app)]
async fn offline_login_restores_the_archive_without_contacting_upstream(_app: Application) {
    let config = config();
    let client = PortalClient::new(config.clone()).unwrap();
    let offline = OfflineAccess::new(config.clone(), PortalSessionManager::new(client), None);
    let builder = Builder::default();
    let repo = DatasetRepository::new(config, &builder);
    let username = "202301001";
    let owner = offline.owner_for_username(username);
    assert_eq!(owner, "student_06a8fd0748d20e29");
    let online = access(&owner, false);
    let key = DatasetKey::unparameterized("profile");
    repo.read(&online, &key, false).await.unwrap();
    repo.snapshots.forget(&owner, &key).await.unwrap();
    offline
        .remember(username, "test-password", json!({"nim": username}), None)
        .await
        .unwrap();
    assert!(matches!(
        offline.login(username, "wrong").await.unwrap(),
        OfflineLogin::WrongPassword
    ));
    let OfflineLogin::Authenticated {
        session_token,
        user_info,
    } = offline.login(username, "test-password").await.unwrap()
    else {
        panic!("offline login failed")
    };
    assert_eq!(user_info["nim"], username);
    let access = offline.access(&session_token).await.unwrap();
    let read = repo.read(&access, &key, true).await.unwrap();
    assert_eq!(read.meta["status"], "offline");
    assert_eq!(read.meta["data_origin"], "archive");
    assert_eq!(read.data, Some(profile("Example Student")));
    assert_eq!(builder.calls.load(Ordering::Relaxed), 1);
    assert!(matches!(
        repo.read(&access, &DatasetKey::unparameterized("missing"), false)
            .await,
        Err(SnapshotError::Offline)
    ));
    assert!(
        !repo
            .queue_refresh(&access, &key, |_| async { panic!("offline refresh") })
            .await
            .unwrap()
    );
    offline.end_offline_session(&session_token).await.unwrap();
    assert!(offline.access(&session_token).await.is_err());
}

#[laravel::test(app = app)]
async fn stale_refresh_is_deduplicated_and_rolled_back_if_dispatch_fails(_app: Application) {
    let builder = Builder::default();
    let repo = DatasetRepository::new(config(), &builder);
    let access = access("student_refresh", false);
    let key = DatasetKey::unparameterized("profile");
    repo.read(&access, &key, false).await.unwrap();
    repo.invalidate(&access, &["profile"]).await.unwrap();
    assert_eq!(
        repo.peek(&access, &key).await.unwrap().meta["status"],
        "stale"
    );
    assert!(
        repo.queue_refresh(&access, &key, |_| async {
            Err(PortalError::Connection.into())
        })
        .await
        .is_err()
    );
    assert_eq!(
        repo.peek(&access, &key).await.unwrap().meta["status"],
        "stale"
    );
    let request = Mutex::new(None);
    assert!(
        repo.queue_refresh(&access, &key, |job| async {
            *request.lock().unwrap() = Some(job);
            Ok(())
        })
        .await
        .unwrap()
    );
    assert!(
        !repo
            .queue_refresh(&access, &key, |_| async { panic!("duplicate refresh") })
            .await
            .unwrap()
    );
    assert_eq!(
        repo.peek(&access, &key).await.unwrap().meta["status"],
        "syncing"
    );
    let request = request.into_inner().unwrap().unwrap();
    repo.run_refresh(request).await.unwrap();
    assert_eq!(
        repo.peek(&access, &key).await.unwrap().meta["status"],
        "synced"
    );
    assert_eq!(builder.calls.load(Ordering::Relaxed), 2);
}

#[laravel::test(app = app)]
async fn background_sync_uses_only_due_opted_in_accounts_and_records_partial_runs(
    _app: Application,
) {
    let mut config = config();
    config.background_sync.datasets = vec![
        "assignments".into(),
        "profile".into(),
        "payments".into(),
        "meeting_detail".into(),
    ];
    let client = PortalClient::new(config.clone()).unwrap();
    let sessions = PortalSessionManager::new(client.clone());
    let offline = OfflineAccess::new(config.clone(), sessions.clone(), None);
    let builder = Builder::default();
    let repo = DatasetRepository::new(config.clone(), &builder);
    let token = "fixture-session";
    let now = laravel::now().timestamp();
    let expires = laravel::now().plus(jiff::ToSpan::hours(1_i64)).timestamp();
    cache::put(&format!("{}{token}", config.session_prefix), json!({
        "username": "202301001", "user_info": {"nim": "202301001"}, "login_time": now,
        "last_activity": now, "expires_at": expires, "upstream_checked_at": now, "is_active": true,
        "is_offline": false, "encrypted_cookies": null, "encrypted_credentials": null, "upstream_revision": 0,
    }), Duration::from_secs(3600)).await.unwrap();
    offline
        .remember_online(token, "test-password", Some(true))
        .await
        .unwrap();
    offline
        .remember("202301002", "test-password", json!({}), Some(false))
        .await
        .unwrap();
    let sync = BackgroundSync::new(config, client, sessions, offline.clone(), &repo);
    let due = sync.due_accounts(None).await.unwrap();
    assert_eq!(due.len(), 1);
    let owner = offline.owner_for_username("202301001");
    assert_eq!(due[0].owner_hash, owner);
    let result = sync.sync_account(due[0].id).await.unwrap();
    assert_eq!(result.status, PortalOfflineAccount::SYNC_PARTIAL);
    assert!(result.error.unwrap().starts_with("payments:"));
    assert_eq!(
        *builder.datasets.lock().unwrap(),
        ["profile", "payments", "assignments"]
    );
    assert!(sync.due_accounts(None).await.unwrap().is_empty());
    let recorded = offline.find(&owner).await.unwrap().unwrap();
    assert_eq!(
        recorded.last_background_sync_status.as_deref(),
        Some("partial")
    );
    assert_eq!(recorded.last_online_login_at, due[0].last_online_login_at);
}

#[laravel::test(app = app)]
async fn invalidated_non_crawl_read_refreshes_immediately_and_bypasses_cooldown(_app: Application) {
    let mut cfg = config();
    cfg.sync.force_cooldown = 30;
    let builder = Builder::default();
    let repo = DatasetRepository::new(cfg, &builder);
    let access = access("student_invalidation_fast", false);
    let key = DatasetKey::new(
        "meeting_detail",
        json!({"meeting_id": "887", "courses_id": "998"})
            .as_object()
            .unwrap()
            .clone(),
    );

    let initial = repo.read(&access, &key, false).await.unwrap();
    assert_eq!(initial.meta["status"], "synced");
    assert_eq!(initial.meta["data_origin"], "server_cache");
    assert_eq!(builder.calls.load(Ordering::Relaxed), 1);

    // Without invalidation, force_fresh within the 30s cooldown serves the snapshot.
    let cooled = repo.read(&access, &key, true).await.unwrap();
    assert_eq!(cooled.meta["data_origin"], "snapshot");
    assert_eq!(builder.calls.load(Ordering::Relaxed), 1);

    // After a write invalidates the dataset, even a normal GET (force_fresh = false)
    // immediately rebuilds with bypass_cache = true (upstream) while keeping
    // meta.requested_fresh = false.
    repo.invalidate(&access, &["meeting_detail"]).await.unwrap();
    let refreshed = repo.read(&access, &key, false).await.unwrap();
    assert_eq!(refreshed.meta["status"], "synced");
    assert_eq!(refreshed.meta["data_origin"], "upstream");
    assert_eq!(refreshed.meta["requested_fresh"], false);
    assert_eq!(builder.calls.load(Ordering::Relaxed), 2);

    // The newly refreshed snapshot is now fresh again and served from snapshot cache.
    let cached = repo.read(&access, &key, false).await.unwrap();
    assert_eq!(cached.meta["status"], "synced");
    assert_eq!(cached.meta["data_origin"], "snapshot");
    assert_eq!(builder.calls.load(Ordering::Relaxed), 2);
}

#[laravel::test(app = app)]
async fn invalidated_crawl_read_returns_patched_snapshot_while_force_bypasses_cooldown(
    _app: Application,
) {
    let mut cfg = config();
    cfg.sync.force_cooldown = 30;
    let builder = Builder::default();
    let repo = DatasetRepository::new(cfg, &builder);
    let access = access("student_invalidation_crawl", false);

    let attendance_key = DatasetKey::new(
        "dashboard",
        json!({"section": "attendance"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let assignments_key = DatasetKey::unparameterized("assignments");
    let now = laravel::now().timestamp();

    repo.snapshots
        .put(
            access.owner(),
            &attendance_key,
            &Snapshot::new(
                json!({
                    "date": "2026-12-22",
                    "classes": [{
                        "courses_id": "998",
                        "meeting_id": "887",
                        "attendance_info": {"status": "open", "time": null},
                        "attendance_status": {"already_marked": false, "status": "open", "label": "Belum absen", "time": null}
                    }]
                }),
                now,
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();
    repo.snapshots
        .put(
            access.owner(),
            &assignments_key,
            &Snapshot::new(
                json!({
                    "assignments": [
                        {"meeting_id": "887", "meeting_number": 6, "meeting_url": "/meeting/887?courses_id=998"},
                        {"meeting_id": "404", "meeting_number": 6, "meeting_url": "/meeting/404?courses_id=111"}
                    ]
                }),
                now,
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();

    assert!(
        repo.patch_attendance(&access, 998, 887, "09:15", true)
            .await
            .unwrap()
    );
    assert!(
        repo.patch_assignment_uploaded(&access, 998, 887, 6)
            .await
            .unwrap()
    );
    repo.invalidate(&access, &["dashboard", "assignments"])
        .await
        .unwrap();

    // Non-forced crawl read returns the write-through patched snapshot immediately (no crawl).
    let attendance = repo.read(&access, &attendance_key, false).await.unwrap();
    assert_eq!(attendance.meta["status"], "stale");
    assert_eq!(
        attendance.data.as_ref().unwrap()["classes"][0]["attendance_info"]["status"],
        "present"
    );
    assert_eq!(
        attendance.data.as_ref().unwrap()["classes"][0]["attendance_info"]["time"],
        "09:15"
    );
    assert_eq!(
        attendance.data.as_ref().unwrap()["classes"][0]["attendance_status"]["already_marked"],
        true
    );

    let assignments = repo.read(&access, &assignments_key, false).await.unwrap();
    assert_eq!(assignments.meta["status"], "stale");
    assert_eq!(
        assignments.data.as_ref().unwrap()["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        assignments.data.as_ref().unwrap()["assignments"][0]["meeting_id"],
        "404"
    );
    assert_eq!(builder.calls.load(Ordering::Relaxed), 0);

    // Explicit force_fresh bypasses the 30s cooldown because the snapshot was invalidated.
    let forced = repo.read(&access, &assignments_key, true).await.unwrap();
    assert_eq!(forced.meta["status"], "synced");
    assert_eq!(forced.meta["data_origin"], "upstream");
    assert_eq!(builder.calls.load(Ordering::Relaxed), 1);
}

#[laravel::test(app = app)]
async fn invalidated_uncached_dataset_bypasses_page_cache_on_first_read(_app: Application) {
    let builder = Builder::default();
    let repo = DatasetRepository::new(config(), &builder);
    let access = access("student_invalidation_uncached", false);
    let key = DatasetKey::new(
        "meeting_detail",
        json!({"meeting_id": "900", "courses_id": "998"})
            .as_object()
            .unwrap()
            .clone(),
    );

    repo.invalidate(&access, &["meeting_detail"]).await.unwrap();
    let first = repo.read(&access, &key, false).await.unwrap();
    assert_eq!(first.meta["status"], "synced");
    assert_eq!(first.meta["data_origin"], "upstream");
    assert_eq!(first.meta["requested_fresh"], false);
    assert_eq!(builder.calls.load(Ordering::Relaxed), 1);
}
