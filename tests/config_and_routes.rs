use app::config::notebook::NotebookConfig;
use app::config::portal::PortalConfig;
use app::config::services::{SanctumConfig, ServicesConfig};
use laravel::Application;
use laravel::testing::prelude::*;

fn app() -> Application {
    app::testing::create()
}

fn custom_env_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("CAMPUS_BASE_URL", "https://portal.example.test/"),
            ("CAMPUS_REQUEST_TIMEOUT", "45"),
            ("CAMPUS_AUTO_RELOGIN", "true"),
            ("PORTAL_MAINTAINERS", "202301001, 202301002"),
            ("NOTEBOOK_AI_PROVIDER", "anthropic"),
            ("NOTEBOOK_DAILY_REQUESTS", "120"),
            ("GEMINI_API_KEY", "test-gemini-key"),
            ("SANCTUM_TOKEN_PREFIX", "mycic_custom_"),
            ("SANCTUM_EXPIRATION", "1440"),
        ])
        .create()
}

#[laravel::test(app = app)]
async fn health_and_scaffold_routes_respond(app: Application) {
    app.get("/up").await.assert_ok();

    app.get("/api/v1/health")
        .await
        .assert_ok()
        .assert_json_path("status", "ok")
        .assert_json_path("runtime", "laravel-rust");

    app.get("/rust/status")
        .await
        .assert_ok()
        .assert_see("Laravel Rust runtime is active.");
}

#[laravel::test(app = app)]
async fn core_config_sections_load_defaults(app: Application) {
    let portal = app.config().section::<PortalConfig>();
    assert_eq!(portal.base_url, "https://portal.invalid");
    assert_eq!(portal.request_timeout, 30);
    assert_eq!(portal.session_prefix, "cic_session_");
    assert_eq!(portal.academic.target_sks, 144);
    assert_eq!(
        portal.thesis.default_thresholds.min_sks.get("D3"),
        Some(&90)
    );
    assert_eq!(
        portal.thesis.default_thresholds.min_sks.get("S1"),
        Some(&120)
    );
    assert_eq!(portal.cache.resources.get("profile"), Some(&600));
    assert_eq!(portal.cache.resources.get("meeting_detail"), Some(&86_400));
    assert_eq!(portal.cache.resources.len(), 18);
    assert_eq!(portal.datasets.len(), 21);
    assert_eq!(portal.endpoints.len(), 43);
    assert!(portal.endpoints.contains_key("login"));
    assert!(portal.endpoints.contains_key("sipandai_dashboard"));
    assert!(portal.endpoints.contains_key("student_skkm"));
    assert_eq!(portal.mobile.token_retention_days, 30);

    let notebook = app.config().section::<NotebookConfig>();
    assert!(notebook.enabled);
    assert_eq!(notebook.ai.provider, "gemini");
    assert_eq!(notebook.limits.daily_requests, 60);
    assert_eq!(notebook.limits.max_upload_kb, 20_480);
    assert_eq!(notebook.uploads.disk, "local");
    assert!(notebook.uploads.mimes.contains(&"pdf".to_string()));

    let services = app.config().section::<ServicesConfig>();
    assert_eq!(services.gemini.model, "gemini-2.5-flash");
    assert_eq!(services.anthropic.version, "2026-10-21");
    assert_eq!(services.expo.timeout, 15);

    let sanctum = app.config().section::<SanctumConfig>();
    assert_eq!(sanctum.token_prefix, "mycic_");
    assert_eq!(sanctum.expiration_minutes, None);
}

#[laravel::test(app = custom_env_app)]
async fn core_config_sections_respect_env_overrides(app: Application) {
    let portal = app.config().section::<PortalConfig>();
    assert_eq!(portal.base_url, "https://portal.example.test");
    assert_eq!(portal.request_timeout, 45);
    assert!(portal.auto_relogin);
    assert_eq!(portal.maintainers, vec!["202301001", "202301002"]);

    let notebook = app.config().section::<NotebookConfig>();
    assert_eq!(notebook.ai.provider, "anthropic");
    assert_eq!(notebook.limits.daily_requests, 120);

    let services = app.config().section::<ServicesConfig>();
    assert_eq!(services.gemini.key.as_deref(), Some("test-gemini-key"));

    let sanctum = app.config().section::<SanctumConfig>();
    assert_eq!(sanctum.token_prefix, "mycic_custom_");
    assert_eq!(sanctum.expiration_minutes, Some(1_440));
}
