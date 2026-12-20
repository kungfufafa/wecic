use std::time::Duration;

use app::auth::sanctum::hash_sanctum_token;
use app::config::portal::PortalConfig;
use app::models::{PortalNotification, PortalPushToken};
use base64::{Engine, engine::general_purpose::STANDARD};
use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use laravel::{Application, Result, cache};
use serde_json::{Value, json};

fn app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_DEBUG", "false"),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("CAMPUS_LOGIN_RATE_LIMIT_ATTEMPTS", "2"),
            ("CAMPUS_ACTION_RATE_LIMIT_ATTEMPTS", "1"),
            ("PORTAL_OWNER_KEY", "fixture-owner-key"),
            ("PORTAL_PREVIOUS_OWNER_KEYS", "former-fixture-key"),
            ("PORTAL_PHP_CACHE_STORE", "database"),
            ("PORTAL_PHP_CACHE_PREFIX", "php-fixture-cache-"),
            ("PORTAL_PHP_CAMPUS_SESSION_PREFIX", "php-campus-"),
        ])
        .refresh_database()
        .create()
}

#[laravel::test(app = app)]
async fn auth_aliases_keep_csrf_token_mode_and_one_login_budget(app: Application) {
    app.post("/api/auth/login")
        .json(json!({}))
        .await
        .assert_status(419);

    for prefix in ["/api", "/api/v1"] {
        app.get(format!("{prefix}/auth/session"))
            .await
            .assert_status(401)
            .assert_json_path("status", "error")
            .assert_json_path("meta.campus_session_valid", false);
        app.post(format!("{prefix}/auth/token"))
            .json(json!({"username": "student"}))
            .await
            .assert_status(422)
            .assert_header_missing("set-cookie")
            .assert_exact_json(json!({
                "status": "error",
                "message": "Username dan password harus diisi",
                "errors": {"password": ["Username dan password harus diisi"]},
            }));
    }
    app.post("/api/v1/auth/token")
        .json(json!({"username": "STUDENT"}))
        .await
        .assert_status(429)
        .assert_json_path("meta.campus_session_valid", false)
        .assert_header("x-ratelimit-remaining", "0");
}

async fn campus_session(app: &Application, token: &str, offline: bool) -> Result<Value> {
    let config = app.config();
    let prefix = &config.section::<PortalConfig>().session_prefix;
    let now = laravel::now().timestamp();
    let user_info = json!({"name": "Example Student"});
    cache::put(
        &format!("{prefix}{token}"),
        json!({
            "username": "202301001",
            "user_info": user_info,
            "login_time": now,
            "last_activity": now,
            "expires_at": "2099-01-01T00:00:00Z",
            "upstream_checked_at": now,
            "is_active": true,
            "is_offline": offline,
            "encrypted_cookies": null,
            "encrypted_credentials": null,
            "upstream_revision": 0,
        }),
        Duration::from_secs(120),
    )
    .await?;
    Ok(user_info)
}

async fn mobile_session(token: &str, user_info: Value) -> Result<String> {
    let (id, bearer) = mobile_token().await?;
    cache::put(
        &format!("portal-mobile-session:{id}"),
        json!({"campus_session_token": token, "campus_user_info": user_info}).to_string(),
        Duration::from_secs(120),
    )
    .await?;
    Ok(bearer)
}

async fn mobile_token() -> Result<(String, String)> {
    let session_id = laravel::str::random(40);
    let now = laravel::now().timestamp();
    let mobile_id = db::table("portal_mobile_sessions")
        .insert_get_id(
            values! {
                "session_id": &session_id, "created_at": now, "updated_at": now,
            },
            "id",
        )
        .await?;
    let plain = format!("mycic_{}", laravel::str::random(32));
    let token_id = db::table("personal_access_tokens")
        .insert_get_id(
            values! {
                "tokenable_type": r"App\Models\PortalMobileSession", "tokenable_id": mobile_id,
                "name": "mobile", "token": hash_sanctum_token(&plain), "abilities": "[\"*\"]",
                "created_at": now, "updated_at": now,
            },
            "id",
        )
        .await?;
    Ok((session_id, format!("Bearer {token_id}|{plain}")))
}

async fn php_expo_session(token: &str) -> Result<String> {
    let (id, bearer) = mobile_token().await?;
    let payload = STANDARD.encode(format!(r#"a:2:{{s:20:"campus_session_token";s:64:"{token}";s:16:"campus_user_info";a:1:{{s:4:"name";s:15:"Example Student";}}}}"#));
    db::table("sessions")
        .insert(values! {
            "id": &id, "payload": payload, "last_activity": laravel::now().timestamp().as_second(),
        })
        .await?;
    let now = laravel::now().timestamp();
    let expiry = "2099-01-01T00:00:00Z";
    let stale = format!("php-fixture-cache-php-campus-{token}");
    let time = now.to_string();
    let len = time.len();
    let value = format!(
        concat!(
            r#"a:9:{{s:5:"token";s:64:"{token}";s:8:"username";s:9:"202301001";"#,
            r#"s:9:"user_info";a:1:{{s:4:"name";s:15:"Example Student";}}s:7:"cookies";a:0:{{}}"#,
            r#"s:10:"login_time";s:{len}:"{time}";s:13:"last_activity";s:{len}:"{time}";"#,
            r#"s:10:"expires_at";s:20:"{expiry}";s:9:"is_active";b:1;s:7:"offline";b:1;}}"#,
        ),
        token = token,
        len = len,
        time = time,
        expiry = expiry
    );
    db::table("cache")
        .insert(values! {
            "key": stale, "value": value, "expiration": now.as_second() + 3600,
        })
        .await?;
    Ok(bearer)
}

#[laravel::test(app = app)]
async fn php_expo_session_payload_is_accepted_on_both_api_versions(app: Application) -> Result<()> {
    let token = "P".repeat(64);
    let bearer = php_expo_session(&token).await?;
    let rust_prefix = &app.config().section::<PortalConfig>().session_prefix;
    for prefix in ["/api", "/api/v1"] {
        cache::forget(&format!("{rust_prefix}{token}")).await?;
        app.get(format!("{prefix}/auth/session"))
            .header("authorization", &bearer)
            .await
            .assert_ok()
            .assert_header_missing("set-cookie")
            .assert_json_path("data.user_info.name", "Example Student")
            .assert_json_path("data.offline", true);
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn php_expo_session_remains_logged_out_while_php_cache_entry_exists(
    app: Application,
) -> Result<()> {
    let token = "P".repeat(64);
    let bearer = php_expo_session(&token).await?;
    app.get("/api/auth/session")
        .header("authorization", &bearer)
        .await
        .assert_ok();
    let config = app.config().section::<PortalConfig>();
    let manager =
        app::portal::PortalSessionManager::new(app::portal::PortalClient::new(config.clone())?);
    campus_session(&app, &token, true).await?;
    assert!(manager.destroy_session(&token).await?);
    assert!(
        db::table("cache")
            .filter(col("key").eq(format!("php-fixture-cache-php-campus-{token}")))
            .exists()
            .await?
    );
    for prefix in ["/api", "/api/v1"] {
        app.get(format!("{prefix}/auth/session"))
            .header("authorization", &bearer)
            .await
            .assert_status(401);
    }
    campus_session(&app, &token, true).await?;
    assert!(manager.get_session(&token).await?.is_none());
    app.get("/api/auth/session")
        .header("authorization", &bearer)
        .await
        .assert_status(401);
    Ok(())
}

#[laravel::test(app = app)]
async fn account_deletion_revokes_php_expo_session_before_its_first_rust_request(
    app: Application,
) -> Result<()> {
    let info = campus_session(&app, "delete-php-account", true).await?;
    let current = mobile_session("delete-php-account", info).await?;
    let other = php_expo_session(&"P".repeat(64)).await?;
    app.delete("/api/v1/account")
        .header("authorization", &current)
        .json(json!({"confirm": true}))
        .await
        .assert_ok()
        .assert_json_path("data.mobile_sessions", 2);
    app.get("/api/auth/session")
        .header("authorization", &other)
        .await
        .assert_status(401);
    Ok(())
}

#[laravel::test(app = app)]
async fn account_deletion_removes_rows_recorded_under_a_previous_owner_key(
    app: Application,
) -> Result<()> {
    let info = campus_session(&app, "delete-rotated-owner", true).await?;
    let bearer = mobile_session("delete-rotated-owner", info).await?;
    let old = PortalNotification::factory()
        .for_owner("student_24d663a5b2acda6f")
        .create()
        .await?;
    let other = PortalNotification::factory()
        .for_owner("student_other_account")
        .create()
        .await?;
    app.delete("/api/account")
        .header("authorization", &bearer)
        .json(json!({"confirm": true}))
        .await
        .assert_ok()
        .assert_json_path("data.notifications", 1);
    assert!(PortalNotification::find(old.id).await?.is_none());
    assert!(PortalNotification::find(other.id).await?.is_some());
    Ok(())
}

#[laravel::test(app = app)]
async fn account_deletion_removes_php_uploads_and_legacy_rust_copies(
    _app: Application,
) -> Result<()> {
    let root = tempfile::tempdir()?;
    let shared = app::testing::configure()
        .with_envs([
            ("PORTAL_SHARED_PRIVATE_ROOT", root.path().to_str().unwrap()),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            ("PORTAL_OWNER_KEY", "fixture-owner-key"),
            ("PORTAL_PREVIOUS_OWNER_KEYS", "former-fixture-key"),
        ])
        .refresh_database()
        .create();
    shared
        .scope(async || {
            let legacy = laravel::storage::fake("local")?;
            let php = laravel::storage::disk("php-private")?;
            let owner = "student_24d663a5b2acda6f";
            let info = campus_session(&shared, "delete-shared-uploads", true).await?;
            let bearer = mobile_session("delete-shared-uploads", info).await?;
            let notebook = db::table("notebooks")
                .insert_get_id(values! {"owner_hash": owner, "title": "My notebook"}, "id")
                .await?;
            let upload = format!("notebook-uploads/{notebook}/notes.pdf");
            let attachment = "portal-outbox/attachment.pdf";
            let rust_queue = format!("portal-outbox/{}.json.enc", hex::encode(<sha2::Sha256 as sha2::Digest>::digest(owner)));
            let unrelated = "portal-outbox/other-student.pdf";
            for path in [&upload, attachment] {
                php.put(path, b"php copy".as_slice()).await?;
                legacy.put(path, b"old rust copy".as_slice()).await?;
            }
            legacy.put(&rust_queue, b"legacy queue".as_slice()).await?;
            php.put(unrelated, b"keep".as_slice()).await?;
            db::table("notebook_sources")
                .insert(values! {
                    "notebook_id": notebook, "kind": "upload", "title": "Notes", "disk_path": &upload,
                })
                .await?;
            db::table("portal_outbox_items")
                .insert(values! {
                    "owner_hash": owner, "action": "assignment_upload", "file_path": attachment,
                    "payload": "{}",
                })
                .await?;
            shared.delete("/api/v1/account")
                .header("authorization", &bearer)
                .json(json!({"confirm": true}))
                .await
                .assert_ok()
                .assert_json_path("data.outbox", 1);
            assert!(
                !db::table("notebooks")
                    .filter(col("id").eq(notebook))
                    .exists()
                    .await?
            );
            assert!(!legacy.exists(&rust_queue).await?);
            for path in [&upload, attachment] {
                assert!(!root.path().join(path).exists());
                assert!(!legacy.exists(path).await?);
            }
            assert!(root.path().join(unrelated).exists());
            Ok(())
        })
        .await
}

#[laravel::test(app = app)]
async fn account_deletion_revokes_the_mobile_token(app: Application) -> Result<()> {
    let info = campus_session(&app, "delete-account", true).await?;
    let bearer = mobile_session("delete-account", info).await?;
    app.delete("/api/v1/account")
        .header("authorization", &bearer)
        .json(json!({"confirm": true}))
        .await
        .assert_ok()
        .assert_json_path("data.mobile_sessions", 1)
        .assert_json_path("meta.campus_session_valid", false);
    app.get("/api/auth/session")
        .header("authorization", &bearer)
        .await
        .assert_status(401);
    Ok(())
}

#[laravel::test(app = app)]
async fn password_routes_require_an_online_campus_session(app: Application) -> Result<()> {
    let info = campus_session(&app, "offline-password", true).await?;
    let bearer = mobile_session("offline-password", info).await?;
    app.get("/api/auth/password/form")
        .header("authorization", &bearer)
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    app.post("/api/v1/auth/password")
        .header("authorization", &bearer)
        .json(json!({}))
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    Ok(())
}

#[laravel::test(app = app)]
async fn mobile_auth_uses_real_token_rows_and_logout_is_not_throttled(
    app: Application,
) -> Result<()> {
    let info = campus_session(&app, "offline-test", true).await?;
    let bearer = mobile_session("offline-test", info).await?;
    let check = app
        .get("/api/v1/auth/session")
        .header("authorization", &bearer)
        .await;
    check
        .assert_ok()
        .assert_header_missing("set-cookie")
        .assert_json_path("data.user_info.name", "Example Student")
        .assert_json_path("data.offline", true)
        .assert_json_path("data.realtime", Value::Null)
        .assert_json_path("meta.campus_session_valid", true);
    assert!(
        check.json()["data"]["channel"]
            .as_str()
            .unwrap()
            .starts_with("portal.session.")
    );

    app.get("/api/v1/ai-consent")
        .header("authorization", &bearer)
        .await
        .assert_ok()
        .assert_header_missing("set-cookie");

    for (prefix, status) in [("/api", 409), ("/api/v1", 429)] {
        app.post(format!("{prefix}/auth/session/refresh"))
            .header("authorization", &bearer)
            .await
            .assert_status(status);
    }
    app.post("/api/v1/auth/logout")
        .header("authorization", &bearer)
        .await
        .assert_ok()
        .assert_header_missing("set-cookie")
        .assert_json_path("message", "Logout berhasil")
        .assert_json_path("meta.campus_session_valid", false);
    app.get("/api/auth/session")
        .header("authorization", &bearer)
        .await
        .assert_status(401);
    app.get("/api/v1/ai-consent")
        .header("authorization", &bearer)
        .await
        .assert_status(401)
        .assert_header_missing("set-cookie");
    assert_eq!(db::table("personal_access_tokens").count().await?, 0);
    Ok(())
}

#[laravel::test(app = app)]
async fn notifications_are_owner_scoped_paged_and_writable_offline(app: Application) -> Result<()> {
    let info = campus_session(&app, "notification-test", true).await?;
    let bearer = mobile_session("notification-test", info).await?;
    let owner = "student_59caf222949bf0ea";
    let first = PortalNotification::factory()
        .for_owner(owner)
        .create()
        .await?;
    let second = PortalNotification::factory()
        .for_owner(owner)
        .create()
        .await?;
    let foreign = PortalNotification::factory()
        .for_owner("student_other")
        .create()
        .await?;
    let first_page = app
        .get("/api/notifications?limit=1")
        .header("authorization", &bearer)
        .await;
    first_page
        .assert_ok()
        .assert_json_path("data.unread_count", 2)
        .assert_json_path("data.items.0.id", second.id)
        .assert_json_path("data.items.0.is_read", false)
        .assert_json_path("data.has_more", true)
        .assert_json_path("data.next_before", second.id);
    assert_eq!(
        first_page.json()["data"]["items"].as_array().unwrap().len(),
        1
    );

    app.get(format!("/api/v1/notifications?before={}", second.id))
        .header("authorization", &bearer)
        .await
        .assert_ok()
        .assert_json_path("data.items.0.id", first.id)
        .assert_json_path("data.has_more", false)
        .assert_json_path("data.next_before", Value::Null);

    app.post("/api/notifications/read")
        .header("authorization", &bearer)
        .json(json!({"ids": [first.id, foreign.id]}))
        .await
        .assert_ok()
        .assert_json_path("data.updated", 1)
        .assert_json_path("data.unread_count", 1);
    app.post("/api/v1/notifications/read")
        .header("authorization", &bearer)
        .json(json!({"all": true, "up_to": second.id}))
        .await
        .assert_ok()
        .assert_header_missing("x-ratelimit-limit")
        .assert_json_path("data.updated", 1)
        .assert_json_path("data.unread_count", 0);
    assert!(
        PortalNotification::find(foreign.id)
            .await?
            .unwrap()
            .read_at
            .is_none()
    );
    app.get("/api/notifications/unread-count")
        .await
        .assert_status(401);
    app.get("/api/v1/notifications?limit=51")
        .header("authorization", &bearer)
        .await
        .assert_status(422)
        .assert_json_path("errors.limit.0", "Jumlah notifikasi maksimal 50.");
    Ok(())
}

#[laravel::test(app = app)]
async fn notification_reads_adopt_rotated_owner_rows(app: Application) -> Result<()> {
    let info = campus_session(&app, "rotated-owner-test", false).await?;
    let bearer = mobile_session("rotated-owner-test", info).await?;
    let current = "student_59caf222949bf0ea";
    let former = "student_24d663a5b2acda6f";
    let newer = PortalNotification::factory()
        .for_owner(current)
        .read()
        .create()
        .await?;
    let duplicate = PortalNotification::factory()
        .for_owner(former)
        .state(move |notice, _| notice.dedupe_key(newer.dedupe_key.clone()))
        .create()
        .await?;
    let older = PortalNotification::factory()
        .for_owner(former)
        .create()
        .await?;
    let device = PortalPushToken::factory()
        .for_owner(former)
        .create()
        .await?;

    app.get("/api/v1/notifications")
        .header("authorization", &bearer)
        .await
        .assert_ok()
        .assert_json_path("data.unread_count", 1)
        .assert_json_path("data.items.0.id", older.id)
        .assert_json_path("data.items.1.id", newer.id)
        .assert_json_path("data.items.1.is_read", true);
    assert!(PortalNotification::find(duplicate.id).await?.is_none());
    assert_eq!(
        PortalNotification::find(older.id)
            .await?
            .unwrap()
            .owner_hash,
        current
    );
    assert_eq!(
        PortalNotification::query()
            .filter(PortalNotification::for_owner(former))
            .count()
            .await?,
        0
    );
    assert_eq!(
        PortalPushToken::find(device.id).await?.unwrap().owner_hash,
        current
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn push_devices_use_the_expo_contract_and_the_bearer_session(app: Application) -> Result<()> {
    let info = campus_session(&app, "device-test", false).await?;
    let bearer = mobile_session("device-test", info).await?;
    let data = json!({
        "token": "ExponentPushToken[synthetic_push_token]",
        "platform": "android",
    });
    let response = app
        .post("/api/v1/devices/push-token")
        .header("authorization", &bearer)
        .json(&data)
        .await;
    response
        .assert_ok()
        .assert_json_path("data.platform", "android");
    assert!(response.json()["data"]["registered_at"].as_str().is_some());
    for expected in [1, 0] {
        app.delete("/api/devices/push-token")
            .header("authorization", &bearer)
            .json(&data)
            .await
            .assert_ok()
            .assert_json_path("data.removed", expected);
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn logout_preserves_push_registrations_for_other_accounts(app: Application) -> Result<()> {
    let info = campus_session(&app, "logout-owner", false).await?;
    let bearer = mobile_session("logout-owner", info).await?;
    let own_push = "ExponentPushToken[own_device]";
    let other_push = "ExponentPushToken[other_device]";
    app.post("/api/v1/devices/push-token")
        .header("authorization", &bearer)
        .json(json!({"token": own_push, "platform": "android"}))
        .await
        .assert_ok();
    let now = laravel::now().timestamp();
    db::table("portal_push_tokens")
        .insert(values! {
            "owner_hash": "student_other_account", "token": other_push, "platform": "android",
            "created_at": now, "updated_at": now,
        })
        .await?;

    app.post("/api/v1/auth/logout")
        .header("authorization", &bearer)
        .json(json!({"push_token": other_push}))
        .await
        .assert_ok();
    let tokens = PortalPushToken::query()
        .pluck(PortalPushToken::token)
        .await?;
    assert_eq!(tokens, [other_push]);
    Ok(())
}
