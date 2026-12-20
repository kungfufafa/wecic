use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app::auth::broadcast::register_portal_channels;
use app::auth::broadcast::{PortalBroadcastActor, PortalSessionChannelAuthorizer};
use app::auth::sanctum::{
    AccessToken, MobileSession, MobileTokenStore, SanctumGuard, hash_sanctum_token,
};
use app::config::services::SanctumConfig;
use app::http::middleware::{
    EnsurePortalOnline, EnsurePortalWebSession, PortalSession, PortalSessionMiddleware,
    PortalSessionStatus, ResolvePortalBroadcastUser, StartPortalSession, VerifyCsrfTokenMiddleware,
};
use app::http::rate_limit::{PortalRateLimiter, mark_failed_login};
use laravel::auth::RequestGuard;
use laravel::http::{Json, Request, Response};
use laravel::session::{Identity, MemoryStore, SessionStore, Write};
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};
use laravel::{Application, Result, abort, abort_with};
use serde_json::{Value, json};

const LIFETIME: Duration = Duration::from_secs(600);
const MOBILE_ID: &str = "MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM";

#[derive(Default)]
struct Tokens {
    touched: Arc<Mutex<Vec<i64>>>,
    revoked: Arc<Mutex<Vec<i64>>>,
}

fn sample_token(id: i64) -> Option<AccessToken> {
    let now = laravel::now().timestamp();
    let ago = |s| now.checked_sub(SignedDuration::from_secs(s)).unwrap();
    let plaintext = match id {
        1 => "current",
        2 => "stale",
        3 => "expired",
        4 => "old",
        5 => "recently-used",
        _ => return None,
    };
    Some(AccessToken {
        id,
        token_hash: hash_sanctum_token(plaintext),
        session: MobileSession {
            id,
            session_id: if id == 2 { "missing" } else { MOBILE_ID }.into(),
        },
        created_at: Some(ago(if id == 4 { 3601 } else { 100 })),
        expires_at: (id == 3).then(|| ago(1)),
        last_used_at: (id == 5).then(|| ago(59)),
    })
}

impl MobileTokenStore for Tokens {
    async fn find_by_id(&self, id: i64) -> Result<Option<AccessToken>> {
        if id == 6 {
            return Err(std::io::Error::other("token storage unavailable").into());
        }
        Ok(sample_token(id))
    }

    async fn find_by_hash(&self, hash: &str) -> Result<Option<AccessToken>> {
        Ok((1..=5)
            .filter_map(sample_token)
            .find(|token| token.token_hash == hash))
    }

    async fn touch(&self, id: i64, _: Timestamp) -> Result<()> {
        self.touched.lock().unwrap().push(id);
        Ok(())
    }

    async fn revoke_stale(&self, session: &MobileSession) -> Result<()> {
        self.revoked.lock().unwrap().push(session.id);
        Ok(())
    }
}

fn guard(tokens: Tokens) -> SanctumGuard<Tokens> {
    SanctumGuard::new(
        tokens,
        &SanctumConfig {
            expiration_minutes: Some(60),
            token_prefix: "mycic_".into(),
        },
    )
}

struct PortalStatus;

impl PortalSessionStatus for PortalStatus {
    async fn validate_session(&self, token: &str) -> Result<bool> {
        match token {
            "error" => Err(std::io::Error::other("portal session storage unavailable").into()),
            "ended" | "passive" => Ok(false),
            _ => Ok(true),
        }
    }

    async fn is_session_usable(&self, token: &str) -> Result<bool> {
        if token == "passive" {
            Ok(true)
        } else {
            self.validate_session(token).await
        }
    }

    async fn is_offline_session(&self, token: Option<&str>) -> Result<bool> {
        Ok(token == Some("offline"))
    }

    async fn offline_reconnect_mode(&self, _: &str) -> Result<Option<String>> {
        Ok(Some("automatic".into()))
    }
}

async fn echo_session(request: Request) -> Json<Value> {
    let session = PortalSession::of(&request).unwrap();
    let id = session.id();
    let actor = request.extension::<PortalBroadcastActor>();
    Json(json!({
        "token": session.get::<String>("campus_session_token"),
        "id": id,
        "mobile": StartPortalSession::mobile_session(&request).map(|session| session.id),
        "token_mode": StartPortalSession::is_token_request(&request),
        "actor": actor.as_ref().map(|actor| actor.auth_identifier()),
        "can_join": PortalSessionChannelAuthorizer::authorize(&request, &id),
        "cross_session": PortalSessionChannelAuthorizer::authorize(&request, "other-session"),
        "offline": session.get::<bool>("campus_offline"),
        "reconnect": session.get::<String>("campus_offline_reconnect"),
    }))
}

async fn login_attempt(request: Request) -> Response {
    match request.header("x-login-result") {
        Some("wrong") => Response::new("wrong").with_status(401),
        Some("offline-wrong") => {
            mark_failed_login(&request);
            Response::new("wrong").with_status(503)
        }
        _ => Response::new("ok"),
    }
}

fn fixture(sessions: MemoryStore, guard: SanctumGuard<Tokens>) -> Application {
    app::http::configure(app::testing::configure())
        .with_envs([
            ("APP_DEBUG", "false"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "app-test"),
            ("REVERB_APP_KEY", "key-test"),
            ("REVERB_APP_SECRET", "secret-test"),
            ("TRUSTED_PROXIES", "10.0.0.0/8, 192.0.2.4"),
            ("CAMPUS_LOGIN_RATE_LIMIT_ATTEMPTS", "3"),
            ("CAMPUS_LOGIN_FAILURE_ATTEMPTS_PER_IP", "2"),
            ("CAMPUS_ACTION_RATE_LIMIT_DECAY", "61"),
        ])
        .with_routing(move |routing, _| {
            routing.channels(register_portal_channels);
            routing.web(|route| {
                route.get("/portal-test/web", echo_session)
                    .middleware(EnsurePortalWebSession::new(Arc::new(PortalStatus)));
                route.get("/portal-test/page", || async { Err::<(), _>(abort(404)) });
            });
            routing.api(move |route| {
                let campus = Arc::new(PortalStatus);
                route.get("/v1/test/session", echo_session)
                    .middleware(StartPortalSession::new(guard.clone(), sessions.clone(), LIFETIME))
                    .middleware(PortalSessionMiddleware::new(campus.clone()))
                    .middleware(ResolvePortalBroadcastUser);
                route.get("/v1/test/online", echo_session)
                    .middleware(StartPortalSession::new(guard.clone(), sessions.clone(), LIFETIME))
                    .middleware(EnsurePortalOnline::new(campus.clone()));
                route.get("/v1/test/download", || async { Err::<(), _>(abort(404)) })
                    .middleware(StartPortalSession::new(guard.clone(), sessions.clone(), LIFETIME))
                    .middleware(PortalSessionMiddleware::new(campus.clone()).page_mode())
                    .middleware(EnsurePortalOnline::new(campus).page_mode());
                route.post("/v1/test/csrf", echo_session)
                    .middleware(StartPortalSession::new(guard.clone(), sessions.clone(), LIFETIME))
                    .middleware(VerifyCsrfTokenMiddleware);
                route.post("/v1/test/token-login", |request: Request| async move {
                    let session = PortalSession::of(&request).unwrap();
                    session.regenerate()?;
                    session.put("campus_session_token", "issued")?;
                    StartPortalSession::bind_mobile_session(&request, Some(MobileSession { id: 9, session_id: session.id() }));
                    Ok::<_, laravel::Error>(Json(json!({"id": session.id(), "mode": StartPortalSession::is_token_request(&request)})))
                }).middleware(StartPortalSession::new(guard.clone(), sessions.clone(), LIFETIME).token_mode())
                    .middleware(VerifyCsrfTokenMiddleware);
                route.get("/v1/test/user", move |mut request: Request| {
                    let guard = guard.clone();
                    async move { Ok::<_, laravel::Error>(Json(json!(guard.user(&mut request).await?.is_some()))) }
                });
                route.get("/v1/test/validation", || async {
                    Err::<(), _>(laravel::Error::from(laravel::validation::InvalidInput::new().with("username", "Wajib diisi.")))
                });
                route.post("/v1/test/large", || async {}).middleware(laravel::http::middleware::LimitBody::bytes(8));
                route.get("/v1/test/throttled/{seconds}", |request: Request| async move {
                    Err::<(), _>(abort_with(429, "Too Many Attempts.").with_header("retry-after", request.route("seconds").unwrap_or_default()))
                });
                route.get("/v1/test/not-found", || async { Err::<(), _>(abort(404)) });
                route.get("/v1/test/failure", || async { Err::<(), laravel::Error>(std::io::Error::other("private detail").into()) });
                route.get("/v1/test/custom", || async { Err::<(), _>(abort_with(403, "  Pesan khusus.  ")) });
                route.get("/v1/test/prebuilt", || async { Response::new(Json(json!({"message": "custom"}))).with_status(400) });
                route.get("/v1/test/ip", |request: Request| async move { request.ip().to_string() });
                route.post("/v1/test/login", login_attempt).middleware(PortalRateLimiter::Login);
                for limiter in [
                    PortalRateLimiter::Read, PortalRateLimiter::ChannelAuth, PortalRateLimiter::Action,
                    PortalRateLimiter::NotebookAi, PortalRateLimiter::NotebookSources,
                ] {
                    route.get(&format!("/v1/test/{}", limiter.name()), || async {}).middleware(limiter);
                }
            });
        })
        .create()
}

fn app() -> Application {
    fixture(MemoryStore::default(), guard(Tokens::default()))
}

#[laravel::test(app = app)]
async fn sanctum_checks_hashes_expiration_and_throttles_last_used_writes() {
    let tokens = Tokens::default();
    let touches = tokens.touched.clone();
    let guard = guard(tokens);
    for valid in ["1|current", "current", "5|recently-used"] {
        assert!(guard.resolve_mobile(Some(valid)).await.unwrap().is_some());
    }
    for invalid in [
        "",
        "+1|current",
        "1|wrong",
        "3|expired",
        "4|old",
        "99|missing",
        &"a".repeat(256),
    ] {
        assert!(guard.resolve_mobile(Some(invalid)).await.unwrap().is_none());
    }
    assert!(guard.resolve_mobile(None).await.unwrap().is_none());
    assert!(guard.resolve_mobile(Some("6|store-error")).await.is_err());
    assert_eq!(*touches.lock().unwrap(), [1, 1]);
}

#[laravel::test(app = app)]
async fn mobile_sessions_do_not_mix_with_browser_data_or_emit_cookies() {
    let tokens = Tokens::default();
    let revoked = tokens.revoked.clone();
    let sessions = MemoryStore::default();
    sessions
        .write(
            MOBILE_ID,
            json!({"campus_session_token":"live"}).to_string(),
            LIFETIME,
            &Identity::default(),
            Write::New,
        )
        .await
        .unwrap();
    let app = fixture(sessions.clone(), guard(tokens));
    app.get("/api/v1/test/session")
        .token("1|current")
        .with_session(json!({"campus_session_token":"wrong"}))
        .await
        .assert_ok()
        .assert_header_missing("set-cookie")
        .assert_json_path("token", "live")
        .assert_json_path("actor", MOBILE_ID)
        .assert_json_path("can_join", true)
        .assert_json_path("cross_session", false)
        .assert_json_path("mobile", 1);
    app.get("/api/v1/test/session")
        .token("1|wrong")
        .with_session(json!({"campus_session_token":"live"}))
        .await
        .assert_status(401)
        .assert_header_missing("set-cookie");
    app.get("/api/v1/test/session")
        .token("2|stale")
        .await
        .assert_status(401);
    assert!(revoked.lock().unwrap().is_empty());
    sessions
        .write(
            "missing",
            json!({"campus_session_token":"now-local"}).to_string(),
            LIFETIME,
            &Identity::default(),
            Write::New,
        )
        .await
        .unwrap();
    app.get("/api/v1/test/session")
        .token("2|stale")
        .await
        .assert_ok()
        .assert_json_path("token", "now-local");
    app.get("/api/v1/test/user")
        .token("1|current")
        .await
        .assert_exact_json(true);
    app.get("/api/v1/test/user").await.assert_exact_json(false);

    let login = app.post("/api/v1/test/token-login").await;
    login
        .assert_ok()
        .assert_header_missing("set-cookie")
        .assert_json_path("mode", true);
    let body = login.json();
    let id = body["id"].as_str().unwrap();
    let stored = sessions.read(id, LIFETIME).await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&stored).unwrap()["campus_session_token"],
        "issued"
    );
}

#[laravel::test(app = app)]
async fn portal_requests_distinguish_missing_expired_failed_and_background_checks(
    app: Application,
) {
    let url = "/api/v1/test/session";
    app.get(url).await.assert_status(401).assert_json_path(
        "message",
        "Sesi kampus tidak ditemukan. Silakan masuk lagi.",
    );
    app.get(url)
        .with_session(json!({"campus_session_token":"ended"}))
        .await
        .assert_status(401)
        .assert_json_path("message", "Sesi kampus sudah berakhir. Silakan masuk lagi.");
    let failed = app
        .get(url)
        .with_session(json!({"campus_session_token":"error"}))
        .await;
    failed
        .assert_status(503)
        .assert_header("retry-after", "5")
        .assert_json_path("meta.campus_session_valid", true);
    app.get(url)
        .header("x-mycic-background", "1")
        .with_session(json!({"campus_session_token":"passive"}))
        .await
        .assert_ok()
        .assert_json_path("can_join", true);
    app.get(url)
        .with_session(json!({"campus_session_token":"passive"}))
        .await
        .assert_status(401);
    app.get("/portal-test/web")
        .await
        .assert_redirect_to("/login");
    app.get("/portal-test/web")
        .with_session(json!({"campus_session_token":"offline"}))
        .await
        .assert_ok()
        .assert_json_path("offline", true)
        .assert_json_path("reconnect", "automatic");
    app.get("/portal-test/web").with_session(json!({"campus_session_token":"live","campus_offline":true,"campus_offline_reconnect":"old"})).await
        .assert_ok().assert_json_path("offline", false).assert_json_path("reconnect", Value::Null);
    app.get("/portal-test/web")
        .with_session(json!({"campus_session_token":"error"}))
        .await
        .assert_status(503)
        .assert_see("Sesi kampus belum bisa diperiksa.");
}

#[laravel::test(app = app)]
async fn page_navigation_and_csrf_follow_the_session_mode(app: Application) {
    let download = "/api/v1/test/download";
    app.get(download).await.assert_redirect_to("/login");
    app.get(download)
        .header("accept", "application/json")
        .await
        .assert_status(401);
    app.get(download)
        .with_session(json!({"campus_session_token":"offline"}))
        .await
        .assert_status(503)
        .assert_see("Belum tersedia di mode offline")
        .assert_header("cache-control", "no-store");
    app.get(download)
        .with_session(json!({"campus_session_token":"live"}))
        .await
        .assert_status(404)
        .assert_header_contains("content-type", "text/html");
    app.get("/api/v1/test/online")
        .with_session(json!({"campus_session_token":"offline"}))
        .await
        .assert_status(503)
        .assert_json_path("meta.offline", true);
    app.get("/api/v1/test/online")
        .await
        .assert_ok()
        .assert_json_path("can_join", false);

    app.post("/api/v1/test/csrf")
        .header("sec-fetch-site", "same-origin")
        .await
        .assert_status(419)
        .assert_json_path(
            "message",
            "Halaman sudah kedaluwarsa. Muat ulang halaman lalu coba lagi.",
        );
    app.post("/api/v1/test/csrf")
        .with_session(json!({"_token":"matching"}))
        .header("x-csrf-token", "matching")
        .await
        .assert_ok()
        .assert_json_path("token_mode", false);
    app.post("/api/v1/test/csrf")
        .token("unknown")
        .await
        .assert_ok()
        .assert_json_path("token_mode", true)
        .assert_json_path("can_join", false)
        .assert_header_missing("set-cookie");
}

#[laravel::test(app = app)]
async fn api_errors_normalize_framework_failures_without_overwriting_custom_bodies(
    app: Application,
) {
    for path in ["/api", "/api/not-found", "/api/v1/unknown"] {
        app.get(path)
            .await
            .assert_status(404)
            .assert_exact_json(json!({"status":"error","message":"Endpoint tidak ditemukan."}));
    }
    app.get("/api/v1/test/not-found")
        .await
        .assert_status(404)
        .assert_json_path("message", "Data yang diminta tidak ditemukan.");
    app.post("/api/v1/test/not-found")
        .await
        .assert_status(405)
        .assert_header_present("allow")
        .assert_json_path("message", "Metode POST tidak didukung endpoint ini.");
    app.get("/api/v1/test/failure")
        .await
        .assert_status(500)
        .assert_exact_json(json!({
            "status":"error","message":"Server sedang bermasalah. Coba lagi sebentar lagi."
        }));
    app.get("/api/v1/test/custom")
        .await
        .assert_status(403)
        .assert_json_path("message", "Pesan khusus.");
    app.get("/api/v1/test/validation")
        .await
        .assert_status(422)
        .assert_json_path("status", "error")
        .assert_json_path("errors.username.0", "Wajib diisi.");
    app.post("/api/v1/test/large")
        .json(json!({"data":"too much"}))
        .await
        .assert_status(413)
        .assert_json_path("message", "Ukuran data yang dikirim melebihi batas server.");
    for (retry, message) in [
        ("5", "Terlalu sering mencoba. Coba lagi dalam 5 detik."),
        ("61", "Terlalu sering mencoba. Coba lagi dalam 2 menit."),
        (
            "later",
            "Terlalu sering mencoba. Tunggu sebentar lalu coba lagi.",
        ),
    ] {
        app.get(format!("/api/v1/test/throttled/{retry}"))
            .await
            .assert_status(429)
            .assert_json_path("message", message);
    }
    app.get("/api/v1/test/prebuilt")
        .await
        .assert_status(400)
        .assert_exact_json(json!({"message":"custom"}));
    app.get("/portal-test/page")
        .await
        .assert_status(404)
        .assert_header_contains("content-type", "text/html");
}

#[laravel::test(app = app)]
async fn registered_private_channel_checks_the_current_session_id(app: Application) {
    let session = app
        .get("/portal-test/web")
        .with_session(json!({"campus_session_token":"live"}))
        .await;
    let body = session.json();
    let id = body["id"].as_str().unwrap();
    let subscribe = |channel: String| json!({"socket_id":"123.456","channel_name": channel});
    app.post("/broadcasting/auth")
        .with_cookies_from(&session)
        .form(subscribe(format!("private-portal.session.{id}")))
        .await
        .assert_ok()
        .assert_json_path_where("auth", |auth: String| auth.starts_with("key-test:"));
    app.post("/broadcasting/auth")
        .with_cookies_from(&session)
        .form(subscribe("private-portal.session.other".into()))
        .await
        .assert_status(403);
    app.post("/broadcasting/auth")
        .form(subscribe(format!("private-portal.session.{id}")))
        .await
        .assert_status(403);
}

#[cfg(feature = "sqlite")]
fn sqlite_app() -> Application {
    app::testing::configure()
        .with_config(|config, _| {
            let mut connection =
                laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            connection.max_connections = 1;
            connection.idle_timeout = None;
            connection.max_lifetime = None;
            config.database.default = "sqlite".into();
            config.database.add_connection("sqlite", connection);
        })
        .create()
}

#[cfg(feature = "sqlite")]
#[laravel::test(app = sqlite_app)]
async fn database_token_store_filters_foreign_tokens_and_revokes_stale_mobile_sessions() {
    use app::auth::sanctum::DatabaseMobileTokens;
    use laravel::db::{self, col, values};

    db::query!(
        "CREATE TABLE portal_mobile_sessions (id INTEGER PRIMARY KEY, session_id TEXT NOT NULL)"
    )
    .statement()
    .await
    .unwrap();
    db::query!("CREATE TABLE personal_access_tokens (
        id INTEGER PRIMARY KEY, tokenable_type TEXT NOT NULL, tokenable_id INTEGER NOT NULL,
        token TEXT NOT NULL, created_at DATETIME, expires_at DATETIME, last_used_at DATETIME, updated_at DATETIME
    )").statement().await.unwrap();
    db::query!("CREATE TABLE portal_push_tokens (id INTEGER PRIMARY KEY, portal_mobile_session_id INTEGER, updated_at DATETIME)")
        .statement().await.unwrap();
    db::table("portal_mobile_sessions")
        .insert(values! { id: 1, session_id: MOBILE_ID })
        .await
        .unwrap();
    db::table("portal_push_tokens")
        .insert(values! { id: 1, portal_mobile_session_id: 1 })
        .await
        .unwrap();
    for (id, kind, plaintext) in [
        (1, r"App\Models\PortalMobileSession", "mobile"),
        (2, r"App\Models\User", "user"),
    ] {
        db::table("personal_access_tokens")
            .insert(values! {
                id: id, tokenable_type: kind, tokenable_id: 1,
                token: hash_sanctum_token(plaintext), created_at: "2026-12-19 00:00:00",
            })
            .await
            .unwrap();
    }
    let lookup = SanctumGuard::new(
        DatabaseMobileTokens,
        &SanctumConfig {
            expiration_minutes: None,
            token_prefix: "mycic_".into(),
        },
    );
    assert!(
        lookup
            .resolve_mobile(Some("2|user"))
            .await
            .unwrap()
            .is_none()
    );
    let mobile = lookup
        .resolve_mobile(Some("mobile"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mobile.session_id, MOBILE_ID);
    assert!(
        DatabaseMobileTokens
            .find_by_id(1)
            .await
            .unwrap()
            .unwrap()
            .last_used_at
            .is_some()
    );
    lookup.revoke_stale(&mobile).await.unwrap();
    assert!(
        lookup
            .resolve_mobile(Some("1|mobile"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::table("portal_push_tokens")
            .filter(col("id").eq(1))
            .filter(col("portal_mobile_session_id").is_null())
            .exists()
            .await
            .unwrap()
    );
    assert!(
        db::table("personal_access_tokens")
            .filter(col("id").eq(2))
            .exists()
            .await
            .unwrap()
    );
}

#[laravel::test(app = app)]
async fn proxy_and_login_limits_use_trusted_addresses_and_count_only_failed_logins(
    app: Application,
) {
    let url = "/api/v1/test/ip";
    app.get(url)
        .with_ip("203.0.113.1".parse::<IpAddr>().unwrap())
        .header("x-forwarded-for", "198.51.100.1")
        .await
        .assert_see("203.0.113.1");
    app.get(url)
        .with_ip("10.0.0.1".parse::<IpAddr>().unwrap())
        .header("x-forwarded-for", "203.0.113.2, 10.0.0.2")
        .await
        .assert_see("203.0.113.2");
    let url = "/api/v1/test/login";
    let ip: IpAddr = "203.0.113.3".parse().unwrap();
    for name in ["one", "two", "three"] {
        app.post(url)
            .with_ip(ip)
            .form(json!({"username":name}))
            .await
            .assert_ok();
    }
    app.post(url)
        .with_ip(ip)
        .form(json!({"username":"four"}))
        .header("x-login-result", "wrong")
        .await
        .assert_status(401);
    app.post(url)
        .with_ip(ip)
        .form(json!({"username":"five"}))
        .header("x-login-result", "offline-wrong")
        .await
        .assert_status(503);
    app.post(url)
        .with_ip(ip)
        .form(json!({"username":"six"}))
        .await
        .assert_status(429)
        .assert_header_present("retry-after")
        .assert_json_path(
            "message",
            "Terlalu banyak login gagal dari jaringan ini. Coba lagi dalam beberapa menit.",
        );
    let ip: IpAddr = "203.0.113.4".parse().unwrap();
    for name in ["Nim", "nim", "NIM"] {
        app.post(url)
            .with_ip(ip)
            .form(json!({"username":name}))
            .await
            .assert_ok();
    }
    app.post(url)
        .with_ip(ip)
        .form(json!({"username":"NiM"}))
        .await
        .assert_status(429)
        .assert_json_path(
            "message",
            "Terlalu banyak percobaan login untuk akun ini. Coba lagi dalam beberapa menit.",
        );
}

#[laravel::test(app = app)]
async fn distinct_read_channel_action_and_notebook_buckets_enforce_their_limits(app: Application) {
    for (limiter, max, retry) in [
        (PortalRateLimiter::Read, 60, 60),
        (PortalRateLimiter::ChannelAuth, 30, 60),
        (PortalRateLimiter::Action, 10, 120),
        (PortalRateLimiter::NotebookAi, 6, 60),
        (PortalRateLimiter::NotebookSources, 20, 60),
    ] {
        let path = format!("/api/v1/test/{}", limiter.name());
        for _ in 0..max {
            app.get(&path).await.assert_ok();
        }
        let response = app.get(&path).await;
        response
            .assert_status(429)
            .assert_header("x-ratelimit-remaining", "0");
        let wait = response
            .header("retry-after")
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert!(((retry - 2)..=retry).contains(&wait));
    }
}
