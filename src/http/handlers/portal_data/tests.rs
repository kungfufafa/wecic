use std::time::Duration;

use laravel::{Application, model::create, testing::prelude::*};
use serde_json::json;

use super::*;
use crate::{
    models::{ExamSubmissionRecord, PortalArchiveVersion, PortalOfflineAccount},
    snapshots::{OfflineLogin, Snapshot, SnapshotSource},
};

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
            ("PORTAL_ARCHIVE_ENABLED", "true"),
            ("PORTAL_ARCHIVE_OFFLINE_LOGIN", "true"),
            ("CAMPUS_REQUEST_TIMEOUT", "1"),
            ("CAMPUS_REQUEST_DELAY", "0"),
            ("CAMPUS_BULK_REQUEST_DELAY", "0"),
            ("PORTAL_REVIEWER_USERNAME", "store-reviewer"),
            ("PORTAL_REVIEWER_PASSWORD", "reviewer-fixture-password"),
        ])
        .refresh_database()
        .create()
}

#[laravel::test(app = app)]
async fn reviewer_dashboard_and_assignments_build_without_snapshots(app: Application) {
    let signed_in = app
        .post("/api/auth/login")
        .with_session(json!({"_token":"matching"}))
        .header("x-csrf-token", "matching")
        .json(json!({"username":"store-reviewer","password":"reviewer-fixture-password"}))
        .await;
    signed_in
        .assert_ok()
        .assert_json_path("data.offline", false);
    app.get("/api/dashboard")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_json_path("meta.status", "synced")
        .assert_json_path("data.user_info.name", "Mahasiswa Contoh");
    let assignments = app
        .get("/api/assignment/pending")
        .with_cookies_from(&signed_in)
        .await;
    assignments.assert_ok().assert_json_path("success", true);
    assert!(assignments.json()["data"]["assignments"].is_array());
}

#[laravel::test(app = app)]
async fn offline_notification_inbox_uses_the_archive_owner(app: Application) {
    let (_, owner, token) = offline_account().await;
    create!(crate::models::PortalNotification {
        owner_hash: owner,
        dedupe_key: "my-fixture-notification",
        r#type: "grade",
        title: "My notification",
    })
    .await
    .unwrap();
    app.get("/api/notifications")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_ok()
        .assert_json_path("data.items.0.title", "My notification");
}

#[laravel::test(app = app)]
async fn first_announcement_read_waits_for_an_in_progress_refresh(app: Application) {
    let signed_in = app
        .post("/api/auth/login")
        .with_session(json!({"_token":"matching"}))
        .header("x-csrf-token", "matching")
        .json(json!({"username":"store-reviewer","password":"reviewer-fixture-password"}))
        .await;
    signed_in.assert_ok();

    let portal = PortalData::new(&laravel::config());
    let owner = portal.offline.owner_for_username("store-reviewer");
    let key = DatasetKey::unparameterized("announcements");
    let lock = laravel::cache::lock(
        &format!(
            "{}:sync",
            crate::snapshots::SnapshotStore::key(&owner, &key)
        ),
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(lock.acquire().await.unwrap());

    let request = async {
        app.get("/api/announcement")
            .with_cookies_from(&signed_in)
            .await
    };
    let complete_refresh = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let snapshot = Snapshot::new(
            json!({"items": [{"title": "Hasil sinkronisasi"}]}),
            laravel::now().timestamp(),
            SnapshotSource::CampusPortal,
        );
        portal
            .repository
            .snapshots
            .put(&owner, &key, &snapshot)
            .await
            .unwrap();
        assert!(lock.release().await.unwrap());
    };
    let (response, ()) = tokio::join!(request, complete_refresh);
    response
        .assert_ok()
        .assert_json_path("data.items.0.title", "Hasil sinkronisasi");
}

#[laravel::test(app = app)]
async fn reviewer_login_does_not_record_offline_credentials(app: Application) {
    let sign_in = app
        .post("/api/v1/auth/token")
        .json(json!({
            "username": "store-reviewer",
            "password": "reviewer-fixture-password",
            "background_sync": true
        }))
        .await;
    sign_in
        .assert_ok()
        .assert_json_path("data.user_info.name", "Mahasiswa Contoh")
        .assert_json_path("data.background_sync", Value::Null);
    let body = sign_in.json();
    let token = body["data"]["token"].as_str().unwrap();
    app.patch("/api/v1/archive/background-sync")
        .header("authorization", format!("Bearer {token}"))
        .json(json!({"enabled": true, "password": "reviewer-fixture-password"}))
        .await
        .assert_status(409);
    let portal = PortalData::new(&laravel::config());
    assert!(
        portal
            .offline
            .find(&portal.offline.owner_for_username("store-reviewer"))
            .await
            .unwrap()
            .is_none()
    );
}

#[laravel::test(app = app)]
async fn offline_login_issues_mobile_bearer_and_preserves_cookie_contract(app: Application) {
    let (portal, owner, _) = offline_account().await;
    portal
        .repository
        .snapshots
        .put(
            &owner,
            &DatasetKey::unparameterized("profile"),
            &Snapshot::new(
                json!({"user_info":{"name":"Student"}}),
                laravel::now().timestamp(),
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();
    let form = json!({"username":"student","password":"password-fixture"});
    let token = app
        .post("/api/v1/auth/token")
        .json(form.clone())
        .await
        .assert_ok()
        .assert_json_path("data.offline", true)
        .assert_json_path("data.token_type", "Bearer")
        .assert_json_path("data.user_info.name", "Student")
        .json()["data"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    app.get("/api/profile")
        .header("authorization", format!("Bearer {token}"))
        .await
        .assert_ok()
        .assert_json_path("user_info.name", "Student")
        .assert_json_path("meta.status", "offline");
    app.get("/api/v1/auth/session")
        .header("authorization", format!("Bearer {token}"))
        .await
        .assert_ok()
        .assert_json_path("data.offline", true)
        .assert_json_path("data.offline_reconnect", "manual");
    let signed_in = app
        .post("/api/auth/login")
        .with_session(json!({"_token":"matching"}))
        .header("x-csrf-token", "matching")
        .json(form)
        .await;
    signed_in
        .assert_ok()
        .assert_json_path("data.offline_reconnect", "manual")
        .assert_json_missing_path("data.token");
    let csrf = signed_in.session("_token").unwrap().as_str().unwrap();
    app.get("/")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/dashboard");
    app.post("/api/auth/session/refresh")
        .with_cookies_from(&signed_in)
        .header("x-csrf-token", csrf)
        .await
        .assert_status(409);
    app.post("/api/auth/logout")
        .with_cookies_from(&signed_in)
        .header("x-csrf-token", csrf)
        .await
        .assert_ok();
    app.get("/api/auth/session")
        .with_cookies_from(&signed_in)
        .await
        .assert_status(401);
}

async fn offline_account() -> (PortalData, String, String) {
    let portal = PortalData::new(&laravel::config());
    let owner = portal.offline.owner_for_username("student");
    let now = laravel::now().timestamp();
    let hash = laravel::hash::make("password-fixture").await.unwrap().0;
    create!(PortalOfflineAccount {
        owner_hash: &owner,
        password_hash: hash,
        user_info: json!({"name":"Student"}),
        last_online_login_at: now,
    })
    .await
    .unwrap();
    let OfflineLogin::Authenticated { session_token, .. } = portal
        .offline
        .login("student", "password-fixture")
        .await
        .unwrap()
    else {
        panic!("fixture should permit offline login");
    };
    (portal, owner, session_token)
}

#[laravel::test(app = app)]
async fn data_routes_reject_missing_sessions_under_both_prefixes(app: Application) {
    for prefix in ["/api", "/api/v1"] {
        for path in [
            "/profile",
            "/dashboard",
            "/attendance/today",
            "/lms/class",
            "/lms/flow",
            "/schedule/class",
            "/class",
            "/class/4",
            "/meeting/8",
            "/finance/payments",
            "/finance/summary",
            "/portal/context",
            "/skkm",
            "/academic/advising",
            "/academic/krs",
            "/academic/krs/5",
            "/academic/grades",
            "/academic/transcript",
            "/assignment/pending",
            "/exam",
            "/thesis",
            "/thesis/readiness",
            "/library",
            "/library/theses",
            "/announcement",
            "/announcement/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "/archive/background-sync",
            "/archive",
            "/archive/files",
            "/archive/files/1",
            "/archive/versions/1",
            "/archive/versions/1/export",
            "/archive/grades",
            "/exam/1",
            "/outbox",
            "/operations/00000000-0000-0000-0000-000000000000",
        ] {
            app.get(format!("{prefix}{path}"))
                .await
                .assert_status(401)
                .assert_json_path("status", "error")
                .assert_json_path(
                    "message",
                    "Sesi kampus tidak ditemukan. Silakan masuk lagi.",
                )
                .assert_json_path("meta.campus_session_valid", false);
        }
    }
}

#[laravel::test(app = app)]
async fn snapshot_reads_keep_php_contract_when_offline(app: Application) {
    let (portal, owner, token) = offline_account().await;
    for (dataset, params, data) in [
        (
            "profile",
            Value::Null,
            json!({"user_info":{"name":"Student"}}),
        ),
        (
            "dashboard",
            Value::Null,
            json!({"user_info":{"name":"Student"}}),
        ),
        (
            "dashboard",
            json!({"section":"attendance"}),
            json!({"date":"2026-01-01","day":"Kamis","current_time":"09:00","classes":[]}),
        ),
        (
            "library",
            Value::Null,
            json!({"source":"config","links":[]}),
        ),
        (
            "thesis_repository",
            Value::Null,
            json!({"complete":true,"records":[{"title":"Sistem Informasi","program":"Informatika","academic_year":"2025/2026","advisor_1":"Dr. Ana, M.Kom."}]}),
        ),
        (
            "announcements",
            Value::Null,
            json!({"items":[{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"Pengumuman Kuliah","deadlines":[{"date":"2000-01-01","is_future":true}]}]}),
        ),
        (
            "lms_classes",
            Value::Null,
            json!({"classes":[{"join_link":{"params":{"id":4,"dosen_id":3,"course_id":2}}}]}),
        ),
        (
            "classes",
            Value::Null,
            json!({"classes":[{"id":4}],"data_sources":["lms","schedule"]}),
        ),
        (
            "schedule",
            Value::Null,
            json!({"semester_info":{"name":"2026"}}),
        ),
        (
            "class_detail",
            json!({"id":4,"dosen_id":3,"course_id":2}),
            json!({"found":true,"delete_url":"https://portal.invalid/?act=jobdel"}),
        ),
        (
            "meeting_detail",
            json!({"meeting_id":8,"courses_id":2}),
            json!({"found":true,"title":"Pertemuan 1"}),
        ),
        (
            "payments",
            Value::Null,
            json!({"outstanding_summary":{"status":"clear","total_amount":0}}),
        ),
        (
            "portal_context",
            Value::Null,
            json!({"academic_period":{"label":"2026"}}),
        ),
        (
            "skkm",
            Value::Null,
            json!({"found":true,"action_url":"https://portal.invalid/?act=addskkm"}),
        ),
        (
            "advising",
            Value::Null,
            json!({"latest_krs_id":5,"krs_history":[{"krs_id":5},{"krs_id":3}]}),
        ),
        (
            "krs_detail",
            json!({"id":5}),
            json!({"found":true,"courses":[]}),
        ),
        (
            "krs",
            Value::Null,
            json!({"found":true,"status":{"state":"validated"},"courses":[{"name":"Skripsi"}]}),
        ),
        (
            "grades",
            Value::Null,
            json!({"transcript_print_url":"https://portal.invalid/private","summary":{"computed":{"sks_total":40,"quality_points_total":130}}}),
        ),
        (
            "assignments",
            Value::Null,
            json!({"assignments":[{"meeting_id":8}]}),
        ),
        (
            "exams",
            Value::Null,
            json!({"source":"class_schedule_fallback","exams":[{"id":17}]}),
        ),
        (
            "thesis",
            Value::Null,
            json!({"status":{"state":"not_enrolled"}}),
        ),
    ] {
        portal
            .repository
            .snapshots
            .put(
                &owner,
                &key(dataset, params),
                &Snapshot::new(
                    data,
                    laravel::now().timestamp(),
                    SnapshotSource::CampusPortal,
                ),
            )
            .await
            .unwrap();
    }
    for (path, field, expected) in [
        ("/profile?fresh=1", "user_info.name", json!("Student")),
        ("/dashboard", "data.user_info.name", json!("Student")),
        ("/academic/krs", "data.insights.study_load", Value::Null),
        ("/library", "data.repository.record_count", json!(1)),
        (
            "/library/theses?q=sistem&pembimbing=Ana",
            "data.items.0.advisors.0.key",
            json!("ana"),
        ),
        (
            "/library/theses?similar_to=Sistem%20Informasi",
            "data.items.0.similarity",
            json!(1.0),
        ),
        (
            "/announcement",
            "data.items.0.deadlines.0.is_future",
            json!(false),
        ),
        (
            "/announcement/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "data.title",
            json!("Pengumuman Kuliah"),
        ),
        ("/lms/class", "classes.0.join_link.params.id", json!(4)),
        (
            "/schedule/class",
            "meta.data_source",
            json!("student_course"),
        ),
        ("/class", "meta.data_source", json!("merged")),
        ("/class/4", "class_detail.delete_url", Value::Null),
        ("/meeting/8?courses_id=2", "meta.meeting_id", json!(8)),
        (
            "/finance/payments",
            "data.outstanding_summary.status",
            json!("clear"),
        ),
        ("/finance/summary", "data.has_outstanding", json!(false)),
        (
            "/portal/context",
            "data.academic_period.label",
            json!("2026"),
        ),
        ("/skkm", "data.action_url", Value::Null),
        ("/academic/advising", "data.latest_krs_id", json!(5)),
        ("/academic/krs/5", "data.navigation.older_krs_id", json!(3)),
        (
            "/academic/grades",
            "data.krs_validation.state",
            json!("validated"),
        ),
        (
            "/academic/transcript?target_ipk=3.5&next_sks=20",
            "data.simulation.required_ips",
            json!(4.0),
        ),
        (
            "/assignment/pending",
            "data.assignments.0.meeting_id",
            json!(8),
        ),
        (
            "/exam",
            "message",
            json!("Exam list retrieved from class schedule fallback."),
        ),
        ("/thesis", "data.krs_hint.awaiting_status", json!(true)),
    ] {
        let response = app
            .get(format!("/api/v1{path}"))
            .with_session(json!({"campus_session_token":token}))
            .await;
        response
            .assert_ok()
            .assert_json_path("status", "success")
            .assert_json_path("meta.status", "offline")
            .assert_json_path("meta.data_origin", "snapshot")
            .assert_json_path("meta.requested_fresh", path.contains("fresh=1"))
            .assert_json_path(field, expected)
            .assert_json_missing_path("data.transcript_print_url");
    }
    app.get("/api/v1/action-items")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_ok()
        .assert_json_path("meta.sources.grades.status", "ready")
        .assert_json_path("meta.campus_session_valid", true)
        .assert_json_path("data.counts.total", 0);
    app.get("/api/attendance/today")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_ok()
        .assert_json_path("success", true)
        .assert_json_path("data.day", "Kamis");
    app.get("/api/thesis/readiness")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_ok()
        .assert_json_path("data.summary.automatic_total", 5)
        .assert_json_path("meta.sources.thesis", "offline");
    app.get("/api/lms/flow?id=4&course_id=2&pertemuan=1")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    app.get("/api/academic/krs/99")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_status(404)
        .assert_json_path("reason", "not_in_history");
    app.get("/api/meeting/8")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_status(422)
        .assert_json_path(
            "errors.courses_id.0",
            "Parameter courses_id wajib diisi. Buka pertemuan dari halaman Kelas.",
        );
}

#[laravel::test(app = app)]
async fn offline_misses_and_background_sync_have_distinct_envelopes(app: Application) {
    laravel::storage::fake("local").unwrap();
    let (_, _, token) = offline_account().await;
    app.get("/api/profile")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true)
        .assert_json_path("meta.campus_session_valid", true);
    app.get("/api/assignment/pending")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_status(503)
        .assert_json_path("success", false)
        .assert_json_path("data", Value::Null)
        .assert_json_path("meta.offline", true)
        .assert_json_missing_path("meta.campus_session_valid");
    app.get("/api/archive/background-sync")
        .with_session(json!({"campus_session_token":token}))
        .await
        .assert_ok()
        .assert_json_path("data.enabled", false)
        .assert_json_path("data.active", false);
    let fields = json!({"campus_session_token":token,"_token":"matching"});
    app.patch("/api/v1/archive/background-sync")
        .json(json!({"enabled":false}))
        .with_session(fields.clone())
        .header("x-csrf-token", "matching")
        .await
        .assert_ok()
        .assert_json_path("data.enabled", false);
    app.post("/api/refresh")
        .json(json!({"domains":["profile"]}))
        .with_session(fields.clone())
        .header("x-csrf-token", "matching")
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    app.patch("/api/archive/background-sync")
        .json(json!({"enabled":true,"password":"password-fixture"}))
        .with_session(fields.clone())
        .header("x-csrf-token", "matching")
        .await
        .assert_status(409)
        .assert_json_path("data.active", false);
    app.post("/api/v1/attendance")
        .json(json!({"courseid":998,"modulesid":887,"pertemuan":6,"kode":"example"}))
        .with_session(fields)
        .header("x-csrf-token", "matching")
        .await
        .assert_status(202)
        .assert_json_path("data.status", "queued_offline");
}

#[laravel::test(app = app)]
async fn offline_submissions_are_queued_and_can_be_cancelled(app: Application) {
    use laravel::http::client::Attachment;

    laravel::storage::fake("local").unwrap();
    let (_, _, token) = offline_account().await;
    let session = json!({"campus_session_token":token,"_token":"matching"});
    for (route, fields, action) in [
        (
            "/api/assignment",
            json!({"courses_id":10,"id":11,"pertemuan":2}),
            "assignment_upload",
        ),
        ("/api/v1/exam", json!({"id":15}), "exam_upload"),
    ] {
        let response = app
            .post(route)
            .form(fields)
            .attach(
                "attachment",
                Attachment::from_data("%PDF-1.4\n", "homework.pdf"),
            )
            .header("x-csrf-token", "matching")
            .with_session(session.clone())
            .await;
        response
            .assert_status(202)
            .assert_json_path("success", true)
            .assert_json_path("data.status", "queued_offline")
            .assert_json_path("data.outbox_item.action", action)
            .assert_json_path("data.outbox_item.file_name", "homework.pdf");
        let id = response.json()["data"]["outbox_item"]["id"]
            .as_u64()
            .unwrap();
        app.get("/api/v1/outbox")
            .with_session(session.clone())
            .await
            .assert_ok()
            .assert_json_path("data.offline", true)
            .assert_json_path("data.queued_count", 1)
            .assert_json_path("data.items.0.id", id);
        app.delete(format!("/api/outbox/{id}"))
            .with_session(session.clone())
            .header("x-csrf-token", "matching")
            .await
            .assert_ok()
            .assert_json_path("data.queued_count", 0);
        app.delete(format!("/api/v1/outbox/{id}"))
            .with_session(session.clone())
            .header("x-csrf-token", "matching")
            .await
            .assert_not_found()
            .assert_json_path(
                "message",
                "Item antrean tidak ditemukan atau sudah diproses.",
            );
    }
    app.delete("/api/v1/assignment")
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    app.get("/api/v1/exam/15")
        .with_session(session.clone())
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    app.post("/api/v1/archive/files/sync")
        .json(json!({"id":10}))
        .with_session(session)
        .header("x-csrf-token", "matching")
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
}

#[laravel::test(app = app)]
async fn archive_deletion_requires_confirmation_and_revokes_offline_access(app: Application) {
    let (portal, owner, token) = offline_account().await;
    portal
        .repository
        .snapshots
        .put(
            &owner,
            &DatasetKey::unparameterized("profile"),
            &Snapshot::new(
                json!({"user_info":{"name":"Student"}}),
                laravel::now().timestamp(),
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();
    let session = json!({"campus_session_token":token,"_token":"matching"});
    app.delete("/api/v1/archive")
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .json(json!({"confirm":false}))
        .await
        .assert_status(422);
    app.delete("/api/archive")
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .json(json!({"confirm":true}))
        .await
        .assert_ok()
        .assert_json_path("data.versions", 0)
        .assert_json_path("data.files", 0);
    app.get("/api/v1/profile")
        .with_session(session)
        .await
        .assert_status(401);
    assert!(portal.offline.find(&owner).await.unwrap().is_none());
    assert!(
        portal
            .repository
            .snapshots
            .get(&owner, &DatasetKey::unparameterized("profile"))
            .await
            .unwrap()
            .is_none()
    );
}

#[laravel::test(app = app)]
async fn support_metadata_is_public_but_download_requires_online_session(app: Application) {
    for prefix in ["/api", "/api/v1"] {
        app.get(format!("{prefix}/support/parameter-help"))
            .await
            .assert_ok()
            .assert_json_path("parameter_guide.validation_rules.id.example", 2265)
            .assert_json_missing_path("meta");
        app.get(format!(
            "{prefix}/support/validate-parameters?id=1&dosen_id=2&course_id=3"
        ))
        .await
        .assert_ok()
        .assert_json_path(
            "validation_result.suggested_api_url",
            "/api/class/1?dosen_id=2&course_id=3",
        );
        app.get(format!("{prefix}/metadata/endpoints?key=assignment_form"))
            .await
            .assert_ok()
            .assert_json_path("data.method", "GET")
            .assert_json_path("meta.grouped", false)
            .assert_json_missing_path("meta.campus_session_valid");
        app.get(format!("{prefix}/support/download"))
            .header("accept", "application/json")
            .await
            .assert_status(401)
            .assert_json_path("meta.campus_session_valid", false);
    }
}

#[laravel::test(app = app)]
async fn archive_versions_are_owner_scoped_and_can_be_reviewed_offline(app: Application) {
    let (_, owner, token) = offline_account().await;
    let hash = DatasetKey::unparameterized("grades").params_hash();
    let now = laravel::now().timestamp();
    let mut ids = Vec::new();
    for (owner, status, content_hash) in [
        (owner.as_str(), "trusted", "baseline"),
        (owner.as_str(), "suspect", "new"),
        ("other-owner", "suspect", "other"),
    ] {
        ids.push(create!(PortalArchiveVersion {
            owner_hash: owner,
            dataset: "grades",
            params_hash: hash.as_str(),
            content_hash: content_hash,
            status: status,
            payload: json!({"value": content_hash, "unsafe": "https://portal.invalid/?act=jobdel"}),
            first_seen_at: now,
            last_seen_at: now,
            seen_count: 1,
            trusted_at: (status == "trusted").then_some(now),
        }).await.unwrap().id);
    }
    let [baseline, suspect, other] = ids[..] else {
        unreachable!()
    };
    let fields = json!({"campus_session_token":token,"_token":"matching"});
    app.get("/api/archive/grades")
        .with_session(fields.clone())
        .await
        .assert_ok()
        .assert_json_path("data.groups.0.open_suspects", 1)
        .assert_json_path("data.versions.0.id", suspect)
        .assert_json_path("data.versions.1.is_current", true);
    app.get(format!("/api/v1/archive/versions/{suspect}"))
        .with_session(fields.clone())
        .await
        .assert_ok()
        .assert_json_path("data.baseline.id", baseline)
        .assert_json_path("data.payload.unsafe", Value::Null)
        .assert_json_path("data.diff_total", 1);
    app.get(format!("/api/archive/versions/{baseline}/export"))
        .with_session(fields.clone())
        .await
        .assert_ok()
        .assert_json_path("version.id", baseline)
        .assert_json_path("payload.unsafe", Value::Null);
    app.get(format!("/api/archive/versions/{other}"))
        .with_session(fields.clone())
        .await
        .assert_not_found();
    for (action, status) in [("reject", "rejected"), ("accept", "trusted")] {
        app.post(format!("/api/v1/archive/versions/{suspect}/{action}"))
            .with_session(fields.clone())
            .header("x-csrf-token", "matching")
            .await
            .assert_ok()
            .assert_json_path("data.version.status", status);
    }
}

#[laravel::test(app = app)]
async fn archive_summary_and_files_keep_owner_scope_and_safe_downloads(app: Application) {
    use crate::models::PortalArchivedFile;

    let (_, owner, token) = offline_account().await;
    let now = laravel::now().timestamp();
    let sha = "aa".repeat(32);
    let config = laravel::config();
    let disk = &config.section::<PortalConfig>().archive.files.disk;
    laravel::storage::fake(disk).unwrap();
    laravel::storage::disk(disk)
        .unwrap()
        .put(&format!("portal-archive/aa/{sha}"), "<svg />")
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (owner, name) in [
        (owner.as_str(), "owned.svg"),
        ("different-owner", "other.svg"),
    ] {
        ids.push(
            create!(PortalArchivedFile {
                owner_hash: owner,
                course_key: "123",
                course_name: "Class fixture",
                kind: "modul",
                source_url: format!("https://campus.invalid/modul/{name}"),
                filename: name,
                mime: "image/svg+xml",
                size: 7,
                sha256: sha.as_str(),
                archived_at: now,
            })
            .await
            .unwrap()
            .id,
        );
    }
    let session = json!({"campus_session_token":token});
    app.get("/api/archive")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.files.count", 1)
        .assert_json_path("data.files.bytes", 7)
        .assert_json_path("meta.campus_session_valid", true);
    app.get("/api/v1/archive/files")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.courses.0.files.0.id", ids[0])
        .assert_json_path("data.courses.0.files.0.kind_label", "Materi")
        .assert_json_missing_path("data.courses.0.files.1");
    app.get(format!("/api/archive/files/{}", ids[0]))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_header("content-type", "application/octet-stream")
        .assert_header("content-security-policy", "sandbox")
        .assert_header_contains("content-disposition", "attachment")
        .assert_see("<svg />");
    app.get(format!("/api/v1/archive/files/{}", ids[1]))
        .with_session(session)
        .await
        .assert_not_found()
        .assert_json_path("message", "Berkas arsip tidak ditemukan.");
}

fn demo_app() -> Application {
    crate::testing::configure()
        .with_envs([("APP_ENV", "local"), ("PORTAL_DEMO", "true")])
        .create()
}

#[laravel::test(app = app)]
async fn exam_detail_returns_only_the_students_matching_stored_submissions(app: Application) {
    let portal = PortalData::new(app.config());
    let (token, campus) = portal
        .sessions
        .create_sandbox_session(crate::demo::Mode::Demo, "exam-detail".into())
        .await
        .unwrap();
    let now = "2026-12-20T07:00:00Z"
        .parse::<laravel::time::Timestamp>()
        .unwrap();
    for (username, exam_id, submission_id, kind, file_name) in [
        (
            campus.username.as_str(),
            99001,
            Some(20),
            Some("UAS / Reguler"),
            "answer.pdf",
        ),
        (
            campus.username.as_str(),
            99001,
            None,
            None,
            "another-answer.pdf",
        ),
        (
            campus.username.as_str(),
            99001,
            Some(30),
            None,
            "99001-UTS-answer.pdf",
        ),
        (
            campus.username.as_str(),
            99002,
            Some(40),
            Some("UAS / Reguler"),
            "different-exam.pdf",
        ),
        (
            "another-student",
            99001,
            Some(50),
            Some("UAS / Reguler"),
            "different-student.pdf",
        ),
    ] {
        create!(ExamSubmissionRecord {
            username: username,
            exam_id: exam_id,
            submission_id: submission_id,
            exam_type: kind.map(str::to_owned),
            file_name: file_name,
            last_seen_at: now,
            source: "upload_refresh",
        })
        .await
        .unwrap();
    }
    let response = app
        .get("/api/v1/exam/99001")
        .with_session(json!({"campus_session_token":token}))
        .await;
    response.assert_ok()
        .assert_json_path("data.exam_detail.exam_type", "UAS")
        .assert_json_path("data.exam_detail.status", "not_uploaded")
        .assert_json_path("data.exam_detail.submissions", json!([]))
        .assert_json_path("data.exam_detail.latest_submission", json!({
            "exam_id":99001,"submission_id":20,"exam_type":"UAS / Reguler","file_name":"answer.pdf",
            "file_url":null,"delete_url":null,"uploaded_at_label":null,"description":null,
            "last_seen_at":"2026-12-20T07:00:00.000000Z","source":"upload_refresh","is_stored":true,
        }));
    let body = response.json();
    let stored = body["data"]["exam_detail"]["stored_submissions"]
        .as_array()
        .unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0]["file_name"], "another-answer.pdf");
    assert_eq!(stored[1], body["data"]["exam_detail"]["latest_submission"]);
}

#[laravel::test(app = demo_app)]
async fn attendance_posts_through_the_portal_submission_service(app: Application) {
    let portal = PortalData::new(app.config());
    let (token, _) = portal
        .sessions
        .create_sandbox_session(crate::demo::Mode::Demo, "attendance-demo".into())
        .await
        .unwrap();
    app.post("/api/attendance")
        .json(json!({"courseid":998,"modulesid":887,"pertemuan":6,"kode":"example"}))
        .with_session(json!({"campus_session_token":token,"_token":"matching"}))
        .header("x-csrf-token", "matching")
        .await
        .assert_ok()
        .assert_json_path("success", true)
        .assert_json_path("data.status", "marked")
        .assert_json_path("data.attendance.status", "present");
}

#[laravel::test(app = demo_app)]
async fn online_sipandai_writes_and_operation_polling_use_the_same_session(app: Application) {
    use laravel::http::client::Attachment;

    laravel::storage::fake("local").unwrap();
    let portal = PortalData::new(app.config());
    let (token, campus) = portal
        .sessions
        .create_sandbox_session(crate::demo::Mode::Demo, "actions-demo".into())
        .await
        .unwrap();
    let session = json!({"campus_session_token":token,"_token":"matching"});
    let response = app
        .post("/api/v1/assignment")
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .form(json!({"courses_id":998,"id":887,"pertemuan":6}))
        .attach(
            "attachment",
            Attachment::from_data("%PDF-1.4\n", "homework.pdf"),
        )
        .await;
    response
        .assert_ok()
        .assert_json_path("data.status", "uploaded");
    let json = response.json();
    let operation = json["data"]["operation_id"].as_str().unwrap();
    let url = format!("/api/operations/{operation}");
    app.get(&url)
        .with_cookies_from(&response)
        .await
        .assert_ok()
        .assert_json_path("data.operation_id", operation)
        .assert_json_path("data.status", "completed")
        .assert_json_missing_path("data.session_id");
    app.get(&url)
        .with_session(session.clone())
        .await
        .assert_not_found();
    app.delete("/api/assignment")
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .json(json!({"id":998,"idx":887,"pertemuan":6}))
        .await
        .assert_ok()
        .assert_json_path("data.status", "deleted");
    app.get("/api/v1/exam/99001")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.exam_detail.exam_id", 99001)
        .assert_json_path("data.exam_detail.form.method", "POST");
    let owner = portal.offline.owner_for_username(&campus.username);
    portal.repository.snapshots.put(&owner, &DatasetKey::unparameterized("lms_classes"),
        &Snapshot::new(json!({"classes":[{"join_link":{"params":{"id":"123","course_id":"998","dosen_id":"456"}}}]}),
        laravel::now().timestamp(), SnapshotSource::CampusPortal)).await.unwrap();
    app.post("/api/archive/files/sync")
        .with_session(session)
        .header("x-csrf-token", "matching")
        .json(json!({"id":123}))
        .await
        .assert_status(202)
        .assert_json_path("data.class_id", "123");
}

#[laravel::test(app = demo_app)]
async fn portal_writes_immediately_update_cached_crawl_reads(app: Application) {
    use laravel::http::client::Attachment;

    laravel::storage::fake("local").unwrap();
    let portal = PortalData::new(app.config());
    let (token, campus) = portal
        .sessions
        .create_sandbox_session(crate::demo::Mode::Demo, "write-through-demo".into())
        .await
        .unwrap();
    let owner = portal.offline.owner_for_username(&campus.username);
    let session = json!({"campus_session_token":token,"_token":"matching"});
    let now = laravel::now().timestamp();

    let attendance_key = DatasetKey::new(
        "dashboard",
        json!({"section": "attendance"})
            .as_object()
            .unwrap()
            .clone(),
    );
    portal
        .repository
        .snapshots
        .put(
            &owner,
            &attendance_key,
            &Snapshot::new(
                json!({
                    "date": "2026-12-22",
                    "classes": [{
                        "courses_id": "998",
                        "meeting_id": "887",
                        "attendance_info": {"status": "open", "time": null}
                    }]
                }),
                now,
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();

    app.post("/api/attendance")
        .json(json!({"courseid":998,"modulesid":887,"pertemuan":6,"kode":"example"}))
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .await
        .assert_ok()
        .assert_json_path("data.status", "marked");

    app.get("/api/attendance/today")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.classes.0.attendance_info.status", "present");

    portal
        .repository
        .snapshots
        .put(
            &owner,
            &DatasetKey::unparameterized("assignments"),
            &Snapshot::new(
                json!({
                    "assignments": [
                        {"meeting_id": "887", "meeting_number": 6, "meeting_url": "/meeting/887?courses_id=998"},
                        {"meeting_id": "555", "meeting_number": 6, "meeting_url": "/meeting/555?courses_id=101"}
                    ]
                }),
                now,
                SnapshotSource::CampusPortal,
            ),
        )
        .await
        .unwrap();

    app.post("/api/v1/assignment")
        .with_session(session.clone())
        .header("x-csrf-token", "matching")
        .form(json!({"courses_id":998,"id":887,"pertemuan":6}))
        .attach(
            "attachment",
            Attachment::from_data("%PDF-1.4\n", "homework.pdf"),
        )
        .await
        .assert_ok()
        .assert_json_path("data.status", "uploaded");

    let pending = app
        .get("/api/assignment/pending")
        .with_session(session)
        .await
        .assert_ok()
        .json();
    let rows = pending["data"]["assignments"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["meeting_id"], "555");
}
