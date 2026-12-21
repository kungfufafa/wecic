use std::fs;
use std::path::Path;
use std::time::Duration;

use app::config::portal::PortalConfig;
use laravel::Application;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

const CSRF: &str = "test-token";
const PROTECTED: &[(&str, &str)] = &[
    ("/password", "password"),
    ("/notebook", "notebook-index"),
    ("/notebook/0042", "notebook-show"),
    ("/notebook/ulasan", "notebook-review"),
    ("/notebook/pengaturan-ai", "notebook-ai-settings"),
];

fn fixture(environment: &str) -> laravel::foundation::ApplicationBuilder {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_owned();
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    for path in ["resources/views", "tests/fixtures/portal"] {
        copy_tree(&project.join(path), &root.join(path));
    }
    let build = root.join("public/build");
    fs::create_dir_all(&build).unwrap();
    fs::write(
        build.join("manifest.json"),
        json!({
            "resources/css/app.css": {"file": "assets/web-app.css", "isEntry": true},
            "resources/js/app.js": {"file": "assets/web-app.js", "isEntry": true},
        })
        .to_string(),
    )
    .unwrap();

    app::testing::configure()
        .with_envs([
            ("APP_ENV", environment),
            ("APP_DEBUG", "false"),
            ("PORTAL_DEMO", "true"),
            ("CAMPUS_BASE_URL", "https://portal.invalid"),
            ("PORTAL_REVIEWER_USERNAME", "rejected-user"),
            ("PORTAL_REVIEWER_PASSWORD", "reviewer-fixture-password"),
            ("NOTEBOOK_AI_PROVIDER", "anthropic"),
            ("NOTEBOOK_AI_INGEST_PROVIDER", "gemini"),
            ("GEMINI_FREE_TIER", "true"),
        ])
        .with_config(move |config, _| config.app.base_path.clone_from(&root))
        .with_services(move |services| {
            services.instance(temp);
        })
}

fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let output = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &output);
        } else {
            fs::copy(entry.path(), output).unwrap();
        }
    }
}

fn app() -> Application {
    fixture("testing").create()
}

fn demo_app() -> Application {
    fixture("local").create()
}

#[laravel::test(app = app)]
async fn missing_web_url_renders_the_custom_404(app: Application) {
    let response = app
        .get("/missing-web-page")
        .header("accept", "text/html")
        .await;
    response
        .assert_not_found()
        .assert_header_contains("content-type", "text/html")
        .assert_see_html(r#"data-page="error-404""#)
        .assert_see("Halaman tidak ditemukan")
        .assert_see("/build/assets/web-app.js");
}

fn reviewer_app() -> Application {
    fixture("production")
        .with_env("PORTAL_DEMO", "false")
        .create()
}

#[cfg(feature = "sqlite")]
fn history_app() -> Application {
    fixture("testing")
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .refresh_database()
        .create()
}

async fn sign_in(app: &Application) -> TestResponse {
    let response = app
        .post("/__demo/session")
        .with_session(json!({"_token": CSRF}))
        .header("x-csrf-token", CSRF)
        .header("accept", "application/json")
        .await;
    response
        .assert_created()
        .assert_session_present("campus_session_token");
    response
}

fn assert_page(response: &TestResponse, page: &str) {
    response
        .assert_ok()
        .assert_header_contains("content-type", "text/html")
        .assert_see_html(&format!(r#"data-page="{page}""#))
        .assert_see_html(r#"<meta name="csrf-token" content=""#)
        .assert_see("/build/assets/web-app.js");
}

#[laravel::test(app = app)]
async fn guest_home_redirects_to_the_login_form(app: Application) {
    app.get("/").await.assert_redirect_to("/login");
    let login = app.get("/login").await;
    assert_page(&login, "login");
    login
        .assert_see_html(r#"id="login-form""#)
        .assert_see_html(r#"data-campus-base="https://portal.invalid""#)
        .assert_see("forgetEndedSession()")
        .assert_dont_see("demo-login-form");
}

#[laravel::test(app = app)]
async fn legal_pages_are_public_and_describe_the_configured_ai_processors(app: Application) {
    for (path, page) in [
        ("/privasi", "legal-privacy"),
        ("/bantuan", "legal-support"),
        ("/hapus-data", "legal-data-deletion"),
    ] {
        let response = app.get(path).await;
        assert_page(&response, page);
        response
            .assert_see("Anthropic Claude")
            .assert_see("Google Gemini")
            .assert_see_html(r#"aria-current="page""#);
    }
}

#[cfg(feature = "sqlite")]
#[laravel::test(app = history_app)]
async fn privacy_and_deletion_disclose_historical_ai_recipients(app: Application) {
    use app::models::NotebookAiConsent;

    NotebookAiConsent::factory()
        .for_provider(Some("openai@previous.example.test+gemini:free".into()))
        .create()
        .await
        .unwrap();
    for path in ["/privasi", "/hapus-data"] {
        app.get(path)
            .await
            .assert_ok()
            .assert_see("layanan AI di previous.example.test");
    }
}

#[laravel::test(app = app)]
async fn protected_pages_redirect_guests_and_invalid_notebook_ids_are_not_routes(app: Application) {
    for &(path, _) in PROTECTED {
        app.get(path).await.assert_redirect_to("/login");
    }
    for id in ["not-a-number", "-42", "9223372036854775808"] {
        app.get(format!("/notebook/{id}")).await.assert_not_found();
    }
    app.get("/dashboard").await.assert_redirect_to("/login");
}

#[laravel::test(app = demo_app)]
async fn valid_campus_session_renders_password_and_all_notebook_templates(app: Application) {
    app.get("/login")
        .await
        .assert_see("/__demo/session")
        .assert_see("tests/fixtures/portal");
    let signed_in = sign_in(&app).await;
    app.get("/")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/dashboard");
    app.get("/login")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/dashboard");
    let session_id = signed_in.json()["session_id"].as_str().unwrap().to_owned();
    let token = signed_in
        .session("campus_session_token")
        .unwrap()
        .as_str()
        .unwrap();
    let dashboard = app.get("/dashboard").with_cookies_from(&signed_in).await;
    dashboard.assert_ok();
    let html = dashboard.text();
    let (_, marker) = html.split_once(r#"data-cache-owner=""#).unwrap();
    let (cache_owner, _) = marker.split_once('"').unwrap();
    assert_eq!(cache_owner.len(), 32);
    for &(path, page) in PROTECTED {
        let response = app.get(path).with_cookies_from(&signed_in).await;
        assert_page(&response, page);
        response
            .assert_see_html(&format!(r#"data-session-id="{session_id}""#))
            .assert_see_html(r#"data-portal-offline="0""#)
            .assert_see_html(&format!(r#"data-cache-owner="{cache_owner}""#))
            .assert_dont_see(token);
        if page == "notebook-show" {
            response
                .assert_see("const notebookId = 42;")
                .assert_see("Jawab langsung")
                .assert_see("anthropic+gemini:free");
        }
    }
}

#[laravel::test(app = app)]
async fn a_missing_campus_session_is_cleared_but_a_check_failure_keeps_it(app: Application) {
    let stale = json!({"campus_session_token": "missing", "campus_user_info": {"name": "stale"}});
    app.get("/")
        .with_session(&stale)
        .await
        .assert_redirect_to("/login")
        .assert_session_missing("campus_session_token")
        .assert_session_missing("campus_user_info");
    let response = app.get("/login").with_session(&stale).await;
    assert_page(&response, "login");
    response
        .assert_session_missing("campus_session_token")
        .assert_see("forgetEndedSession()");
    app.get("/notebook")
        .with_session(&stale)
        .await
        .assert_redirect_to("/login")
        .assert_session_missing("campus_session_token");

    let prefix = &app.config().section::<PortalConfig>().session_prefix;
    let invalid_session_key = format!("{prefix}missing");
    laravel::cache::put(
        &invalid_session_key,
        "invalid session record",
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    app.get("/")
        .with_session(&stale)
        .await
        .assert_redirect_to("/dashboard")
        .assert_session_has("campus_session_token", "missing");
    let response = app.get("/login").with_session(&stale).await;
    assert_page(&response, "login");
    response
        .assert_session_has("campus_session_token", "missing")
        .assert_dont_see("forgetEndedSession()");
    app.get("/notebook")
        .with_session(&stale)
        .await
        .assert_status(503);
}

#[laravel::test(app = app)]
async fn browser_auth_actions_require_csrf_and_validate_login_input(app: Application) {
    for path in [
        "/api/auth/login",
        "/api/auth/logout",
        "/api/auth/session/refresh",
        "/api/auth/password",
    ] {
        app.post(path)
            .header("sec-fetch-site", "same-origin")
            .await
            .assert_status(419);
    }
    app.post("/api/auth/login")
        .with_session(json!({"_token": CSRF}))
        .header("x-csrf-token", CSRF)
        .json(json!({"username": " ", "password": ""}))
        .await
        .assert_status(422)
        .assert_json_path("errors.username.0", "Username dan password harus diisi");
    app.post("/api/auth/login")
        .with_session(json!({"_token": CSRF}))
        .header("x-csrf-token", CSRF)
        .json(json!({"username": " rejected-user ", "password": "test-password"}))
        .await
        .assert_status(401)
        .assert_json_path("meta.campus_session_valid", false)
        .assert_session_missing("campus_session_token");
    for path in ["/api/auth/session", "/api/auth/password/form"] {
        app.get(path)
            .await
            .assert_status(401)
            .assert_json_path("meta.campus_session_valid", false);
    }
    for path in ["/api/auth/session/refresh", "/api/auth/password"] {
        app.post(path)
            .with_session(json!({"_token": CSRF}))
            .header("x-csrf-token", CSRF)
            .await
            .assert_status(401)
            .assert_json_path("meta.campus_session_valid", false);
    }
}

#[laravel::test(app = demo_app)]
async fn session_check_and_logout_use_the_cookie_and_rotate_csrf(app: Application) {
    let signed_in = sign_in(&app).await;
    let csrf = signed_in.session("_token").unwrap().as_str().unwrap();
    app.get("/api/auth/session")
        .with_cookies_from(&signed_in)
        .header("x-mycic-background", "1")
        .await
        .assert_ok()
        .assert_json_path("data.user_info.name", "Mahasiswa Contoh")
        .assert_json_path("meta.campus_session_valid", true);
    let logged_out = app
        .post("/api/auth/logout")
        .with_cookies_from(&signed_in)
        .header("x-csrf-token", csrf)
        .await;
    logged_out
        .assert_ok()
        .assert_json_path("meta.campus_session_valid", false)
        .assert_session_missing("campus_session_token");
    assert_ne!(logged_out.session("_token"), signed_in.session("_token"));
    for cookie_source in [&signed_in, &logged_out] {
        app.get("/notebook")
            .with_cookies_from(cookie_source)
            .await
            .assert_redirect_to("/login");
    }

    app.post("/api/auth/session/refresh")
        .with_session(json!({"_token": CSRF, "campus_session_token": "expired"}))
        .header("x-csrf-token", CSRF)
        .await
        .assert_status(401)
        .assert_session_missing("campus_session_token");
}

#[laravel::test(app = demo_app)]
async fn password_form_metadata_is_redacted_and_password_aliases_preserve_spaces(app: Application) {
    let signed_in = sign_in(&app).await;
    let csrf = signed_in.session("_token").unwrap().as_str().unwrap();
    let metadata = app
        .get("/api/auth/password/form")
        .with_cookies_from(&signed_in)
        .await;
    metadata
        .assert_ok()
        .assert_json_path("data.method", "POST")
        .assert_json_path("data.fields.data[password].has_value", false);
    assert!(
        metadata.json()["data"]["fields"]["data[password]"]
            .get("value")
            .is_none()
    );
    let versioned_metadata = app
        .get("/api/v1/auth/password/form")
        .with_cookies_from(&signed_in)
        .await;
    versioned_metadata.assert_ok();
    assert_eq!(
        metadata.json()["data"]["fields"],
        versioned_metadata.json()["data"]["fields"]
    );
    app.post("/api/auth/password")
        .with_cookies_from(&signed_in)
        .header("x-csrf-token", csrf)
        .json(json!({"data": {"passwordold": " secret ", "password": " new1 ", "konfirm": "new1"}}))
        .await
        .assert_status(422)
        .assert_json_path(
            "errors.new_password.0",
            "Konfirmasi password baru tidak sesuai.",
        );
    app.post("/api/auth/password")
        .with_cookies_from(&signed_in)
        .header("x-csrf-token", csrf)
        .json(
            json!({"data": {"passwordold": " secret ", "password": " new1 ", "konfirm": " new1 "}}),
        )
        .await
        .assert_ok()
        .assert_json_path("success", true)
        .assert_json_path("meta.simulated", true);
}

#[laravel::test(app = reviewer_app)]
async fn reviewer_password_change_is_reported_as_simulated(app: Application) {
    let signed_in = app
        .post("/api/auth/login")
        .with_session(json!({"_token": CSRF}))
        .header("x-csrf-token", CSRF)
        .json(json!({"username":"rejected-user","password":"reviewer-fixture-password"}))
        .await;
    signed_in.assert_ok();
    let csrf = signed_in.session("_token").unwrap().as_str().unwrap();
    app.post("/api/auth/password")
        .with_cookies_from(&signed_in)
        .header("x-csrf-token", csrf)
        .json(json!({
            "current_password": "reviewer-fixture-password",
            "new_password": "new-fixture-password",
            "new_password_confirmation": "new-fixture-password"
        }))
        .await
        .assert_ok()
        .assert_json_path("meta.simulated", true)
        .assert_json_path(
            "message",
            "Password berhasil diubah (mode demo: password akun ini tetap sama)",
        );
}
