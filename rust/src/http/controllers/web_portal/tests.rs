use std::{fs, path::Path};

use laravel::Application;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::extractors::announcement::stable_id_of;
use crate::models::PortalNotification;
use crate::portal::{PortalClient, PortalSessionManager};
use crate::snapshots::{
    DataArchive, DatasetKey, OfflineAccess, OfflineLogin, Snapshot, SnapshotSource, SnapshotStore,
};

const LEGACY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PAGES: &[(&str, &str)] = &[
    ("/dashboard", "dashboard"),
    ("/profile", "profile"),
    ("/finance", "finance"),
    ("/class", "class-index"),
    (
        "/class/42?dosen_id=lecturer-2&course_id=course-3",
        "class-show",
    ),
    (
        "/meeting/meeting-7?courses_id=course-3&course_id=unused",
        "meeting-show",
    ),
    ("/exam", "exam-index"),
    ("/exam/exam-7", "exam-show"),
    ("/krs?tab=riwayat", "krs-index"),
    ("/krs/42", "krs-show"),
    ("/grades", "grades-index"),
    ("/transcript", "transcript-index"),
    ("/announcement", "announcement-index"),
    (
        "/announcement/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "announcement-show",
    ),
    ("/skkm", "skkm-index"),
    ("/thesis", "thesis-index"),
    ("/library", "library-index"),
    ("/library/theses?q=Rust", "library-theses"),
    ("/more", "more-index"),
    ("/account/delete", "account-delete"),
    ("/notifications", "notification-index"),
    ("/archive", "archive-index"),
    ("/archive/grades", "archive-show"),
];

fn copy_views(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_views(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}

fn app() -> Application {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().to_owned();
    copy_views(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/views"),
        &root.join("resources/views"),
    );
    let build = root.join("public/build");
    fs::create_dir_all(&build).unwrap();
    fs::write(
        build.join("manifest.json"),
        json!({
            "resources/css/app.css": {"file": "assets/app-test.css", "isEntry": true},
            "resources/js/app.js": {"file": "assets/app-test.js", "isEntry": true},
        })
        .to_string(),
    )
    .unwrap();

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
        .with_config(move |config, _| config.app.base_path.clone_from(&root))
        .with_services(move |services| {
            services.instance(temporary);
        })
        .refresh_database()
        .create()
}

async fn sign_in_offline(app: &Application, username: &str) -> (String, Value) {
    let config = app.config();
    let portal = config.section::<PortalConfig>().clone();
    let sessions = PortalSessionManager::new(PortalClient::new(portal.clone()).unwrap());
    let offline = OfflineAccess::new(portal, sessions, config.app.key.as_deref());
    let owner = offline.owner_for_username(username);
    offline
        .remember(
            username,
            "offline-fixture",
            json!({"name": "Mahasiswa Contoh", "nim": username}),
            None,
        )
        .await
        .unwrap();
    let OfflineLogin::Authenticated {
        session_token,
        user_info,
    } = offline.login(username, "offline-fixture").await.unwrap()
    else {
        panic!("offline fixture did not authenticate");
    };
    (
        owner,
        json!({
            "campus_session_token": session_token,
            "campus_user_info": user_info,
        }),
    )
}

#[laravel::test(app = app)]
async fn every_portal_route_renders_for_an_offline_student(app: Application) {
    let (owner, session) = sign_in_offline(&app, "20230001").await;
    let config = app.config();
    let archive = DataArchive::new(config.section::<PortalConfig>().clone());
    let (version_id, _) = archive_version(&archive, &owner).await;
    let print = format!("/archive/versions/{version_id}/print");
    for (path, page) in PAGES
        .iter()
        .copied()
        .chain([(print.as_str(), "archive-print")])
    {
        let response = app.get(path).with_session(&session).await;
        assert_eq!(response.status(), 200, "{path}: {}", response.text());
        response
            .assert_see_html(&format!(r#"data-auth="required" data-page="{page}""#))
            .assert_see_html(r#"data-portal-offline="1""#)
            .assert_see_html(r#"data-portal-offline-reconnect="manual""#)
            .assert_see_html("data-portal-offline-banner");
        let html = response.text();
        let (_, meta) = html.split_once(r#"name="csrf-token" content=""#).unwrap();
        let (csrf, _) = meta.split_once('"').unwrap();
        assert!(!csrf.is_empty(), "{path}");
        response.assert_session_has("_token", csrf);
        let (_, marker) = html.split_once(r#"data-cache-owner=""#).unwrap();
        let (cache_owner, _) = marker.split_once('"').unwrap();
        assert!(super::lower_hex(cache_owner, 32));
        assert!(!html.contains(&owner));
    }
}

#[laravel::test(app = app)]
async fn portal_routes_redirect_guests_and_ended_sessions(app: Application) {
    for (path, _) in PAGES
        .iter()
        .copied()
        .chain([("/archive/versions/1/print", "archive-print")])
    {
        app.get(path).await.assert_redirect_to("/login");
        let response = app
            .get(path)
            .with_session(json!({
                "campus_session_token": "expired",
                "campus_user_info": {"name": "Expired student"},
            }))
            .await;
        response.assert_redirect_to("/login");
        assert!(response.session("campus_session_token").is_none());
        assert!(response.session("campus_user_info").is_none());
    }
    for path in [
        "/krs/bad",
        "/announcement/123",
        "/archive/x-y",
        "/archive/versions/no/print",
    ] {
        app.get(path).await.assert_not_found();
    }
}

#[laravel::test(app = app)]
async fn dynamic_pages_render_route_parameters_and_query_aliases(app: Application) {
    let (_, session) = sign_in_offline(&app, "20230001").await;
    for (path, expected) in [
        (
            "/class/42?dosen_id=lecturer-2&course_id=course%203",
            r#"const courseId = "course 3";"#,
        ),
        (
            "/class/42?dosen_id=lecturer-2",
            r#"const dosenId = "lecturer-2";"#,
        ),
        (
            "/meeting/meeting-7?courses_id=preferred&course_id=fallback",
            r#"const coursesId = "preferred";"#,
        ),
        (
            "/meeting/meeting-7?course_id=fallback",
            r#"const coursesId = "fallback";"#,
        ),
        ("/meeting/meeting-7", r#"const coursesId = null;"#),
        ("/exam/exam-7", r#"const examId = "exam-7";"#),
        ("/krs/42", r#"data-krs-id="42""#),
    ] {
        app.get(path)
            .with_session(&session)
            .await
            .assert_ok()
            .assert_see_html(expected);
    }
    for tab in ["riwayat", "invalid"] {
        let response = app
            .get(format!("/krs?tab={tab}"))
            .with_session(&session)
            .await;
        response.assert_ok();
        let html = response.text();
        let (_, riwayat) = html.split_once(r#"id="krs-tab-riwayat""#).unwrap();
        let (button, _) = riwayat.split_once('>').unwrap();
        assert!(button.contains(&format!(r#"aria-selected="{}""#, tab == "riwayat")));
    }
}

async fn archive_version(archive: &DataArchive, owner: &str) -> (i64, String) {
    let key = DatasetKey::new(
        "krs_detail",
        json!({"id": "42"}).as_object().unwrap().clone(),
    );
    archive
        .record(
            owner,
            &key,
            json!({"found": true, "courses": [{"name": "Mata Kuliah Arsip"}]}),
            laravel::now().timestamp(),
        )
        .await
        .unwrap();
    let version = archive
        .versions(owner, "krs_detail", None)
        .await
        .unwrap()
        .remove(0);
    (version.id, key.params_hash())
}

#[laravel::test(app = app)]
async fn archive_show_and_print_only_resolve_the_signed_in_students_versions(app: Application) {
    let (owner, session) = sign_in_offline(&app, "20230001").await;
    let (_, other_session) = sign_in_offline(&app, "20230002").await;
    let config = app.config();
    let archive = DataArchive::new(config.section::<PortalConfig>().clone());
    let (version, hash) = archive_version(&archive, &owner).await;
    let show = format!("/archive/krs_detail?version={version}");
    let print = format!("/archive/versions/{version}/print");

    app.get(&show)
        .with_session(&session)
        .await
        .assert_ok()
        .assert_see_html(&format!(r#"paramsHash: "{hash}""#));
    app.get(&show)
        .with_session(&other_session)
        .await
        .assert_ok()
        .assert_see_html("paramsHash: null");
    app.get(format!(
        "/archive/krs_detail?version={version}&params_hash=invalid"
    ))
    .with_session(&session)
    .await
    .assert_ok()
    .assert_see_html("paramsHash: null");
    app.get(&print)
        .with_session(&session)
        .await
        .assert_ok()
        .assert_see("Mata Kuliah Arsip")
        .assert_see("Mahasiswa Contoh");
    app.get(&print)
        .with_session(&other_session)
        .await
        .assert_not_found();
    app.get("/archive/unknown_dataset")
        .with_session(&session)
        .await
        .assert_not_found();
}

#[laravel::test(app = app)]
async fn announcement_alias_uses_the_owner_snapshot_and_follows_owned_notifications(
    app: Application,
) {
    let (owner, session) = sign_in_offline(&app, "20230001").await;
    let (other_owner, other_session) = sign_in_offline(&app, "20230002").await;
    let mut item = json!({
        "id": LEGACY, "legacy_id": LEGACY, "title": "Jadwal Ujian",
        "published_date": "2026-11-01", "publisher_unit": "Akademik", "body_text": "Pengumuman kampus",
    });
    let current = stable_id_of(&item).unwrap();
    item["id"] = json!(current);
    let key = DatasetKey::unparameterized("announcements");
    let config = app.config();
    let portal = config.section::<PortalConfig>();
    let snapshots = SnapshotStore::new(portal.sync.snapshot_retention);
    let data = json!({"items": [item]});
    snapshots
        .put(
            &owner,
            &key,
            &Snapshot::new(
                data.clone(),
                laravel::now().timestamp(),
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();
    DataArchive::new(portal.clone())
        .record(&owner, &key, data, laravel::now().timestamp())
        .await
        .unwrap();
    let legacy_url = format!("/announcement/{LEGACY}");
    for owner in [&owner, &other_owner] {
        create!(PortalNotification {
            owner_hash: owner,
            r#type: "announcement",
            dataset: "announcements",
            record_key: LEGACY,
            dedupe_key: format!("dedupe-{owner}"),
            title: "Jadwal Ujian",
            url: format!("{legacy_url}?from=inbox#detail"),
            urgency: "info",
        })
        .await
        .unwrap();
    }
    let current_url = format!("/announcement/{current}");
    let alias_url = format!("{legacy_url}?from=old%20link");
    let redirect = format!("{current_url}?from=old%20link");
    app.get(&alias_url)
        .with_session(&session)
        .await
        .assert_redirect_to(&redirect);
    app.get(&current_url)
        .with_session(&session)
        .await
        .assert_ok();
    app.get(&legacy_url)
        .with_session(&other_session)
        .await
        .assert_ok();
    for (owner, expected_id, expected_url) in [
        (&owner, current.as_str(), current_url.as_str()),
        (&other_owner, LEGACY, legacy_url.as_str()),
    ] {
        let notification = PortalNotification::query()
            .filter(PortalNotification::for_owner(owner))
            .first()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(notification.record_key.as_deref(), Some(expected_id));
        assert_eq!(
            notification.url,
            Some(format!("{expected_url}?from=inbox#detail"))
        );
        assert_eq!(notification.dedupe_key, format!("dedupe-{owner}"));
    }
    snapshots.forget(&owner, &key).await.unwrap();
    app.get(&legacy_url)
        .with_session(&session)
        .await
        .assert_redirect_to(&current_url);
}
