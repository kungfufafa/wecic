use super::*;
use crate::config::portal::PortalConfig;
use laravel::config::Env;
use laravel::{Application, crypt};
use reqwest::Url;
use std::fs;
use std::time::Duration;
use wiremock::matchers::{body_string_contains, header, header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PAGE: &str = r#"<title>Portal</title>
<form action="/search"><input type="password" name="unrelated"></form>
<form method="post" action="?mod=loginact&amp;type=student">
<input name="csrf" type="hidden" value="fresh-csrf">
<input name="txt_username"><input name="txt_password" type="password"></form>"#;
const DASHBOARD: &str = r#"<title>Dashboard Mahasiswa</title>
<h1 class="student-name">Example Student</h1><table class="table">
<tr><td>NIM</td><td>:</td><td>202301001</td></tr>
<tr><td>Program Studi</td><td>:</td><td>Teknik Informatika</td></tr></table>
<script>const message = 'session expired';</script><a href="?mod=logout">Log out</a>"#;
const LOGIN_FORM: &str = r#"<title>Silahkan Login</title><input name="txt_password">"#;

fn portal_app() -> Application {
    crate::testing::configure()
        .with_envs([
            (
                "APP_KEY",
                "base64:AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=",
            ),
            ("APP_CIPHER", "AES-256-CBC"),
        ])
        .create()
}

fn test_client(server: &MockServer, auto_relogin: bool) -> PortalClient {
    test_client_with_env(
        server,
        [(
            "CAMPUS_AUTO_RELOGIN",
            if auto_relogin { "true" } else { "false" },
        )],
    )
}

fn test_client_with_env<'a>(
    server: &MockServer,
    extra: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> PortalClient {
    let base = server.uri();
    let env: Env = extra
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .chain([("CAMPUS_BASE_URL".to_owned(), base.clone())])
        .collect();
    PortalClient::with_guard(
        PortalConfig::from_env(&env),
        PortalUrlGuard::parse(&base).unwrap(),
    )
    .configure_transport(|builder| builder.no_proxy())
}

#[laravel::test(app = portal_app)]
fn php_cache_prefixes_use_only_php_namespace_settings(_app: Application) {
    let prefix = |store, php_name, overrides: &[(&str, &str)]| {
        let env: Env = [
            ("APP_NAME", "MyCIC"),
            ("CACHE_PREFIX", "rust-cache-"),
            ("REDIS_PREFIX", "rust-redis-"),
            ("PORTAL_PHP_CACHE_STORE", store),
            ("PORTAL_PHP_APP_NAME", php_name),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .chain(
            overrides
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        )
        .collect();
        PortalConfig::from_env(&env).cache.php.unwrap().prefix
    };
    assert_eq!(prefix("database", "", &[]), "laravel-cache-");
    assert_eq!(prefix("redis", "", &[]), "laravel-database-laravel-cache-");
    assert_eq!(prefix("database", "My App", &[]), "my-app-cache-");
    assert_eq!(
        prefix("redis", "My App", &[]),
        "my-app-database-my-app-cache-"
    );
    assert_eq!(
        prefix("database", "  My__App@Campus!  ", &[]),
        "my-app-at-campus-cache-"
    );
    assert_eq!(
        prefix(
            "redis",
            "My App",
            &[
                ("PORTAL_PHP_CACHE_PREFIX", "php-cache-"),
                ("PORTAL_PHP_REDIS_PREFIX", "php-redis-")
            ]
        ),
        "php-redis-php-cache-"
    );
}

#[cfg(feature = "sqlite")]
fn php_cache_app() -> Application {
    crate::testing::configure()
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            (
                "APP_KEY",
                "base64:AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=",
            ),
            ("APP_CIPHER", "AES-256-CBC"),
        ])
        .create()
}

#[cfg(feature = "sqlite")]
#[laravel::test(app = php_cache_app)]
async fn reads_php_cache_and_uses_profile_and_both_class_lists_for_recording(_app: Application) {
    use jiff::{Timestamp, ToSpan};
    use laravel::db;

    db::query!("CREATE TABLE cache (key TEXT PRIMARY KEY, value TEXT NOT NULL, expiration INTEGER NOT NULL)")
        .statement()
        .await
        .unwrap();
    let server = MockServer::start().await;
    let client = test_client_with_env(
        &server,
        [
            ("PORTAL_PHP_CACHE_STORE", "database"),
            ("PORTAL_PHP_CACHE_PREFIX", "php-test-"),
            ("CAMPUS_SESSION_PREFIX", "shared-campus-"),
        ],
    );
    let manager = PortalSessionManager::new(client.clone());
    let now = Timestamp::now();
    let expires = now.checked_add(300.seconds()).unwrap();
    let insert = |key: String, value: String, expiration: i64| async move {
        let key = format!("php-test-{key}");
        db::query!(
            "INSERT INTO cache (key, value, expiration) VALUES ({key}, {value}, {expiration})"
        )
        .insert()
        .await
        .unwrap();
    };
    let token = "P".repeat(64);
    let expired_token = "E".repeat(64);
    let php_cookies = serde_json::json!([{
        "Name": "sid", "Value": "php-demo-cookie", "Domain": "127.0.0.1",
        "Path": "/portal/", "Expires": expires.as_second(), "Secure": false, "HttpOnly": true
    }]);
    let sealed = crypt::encrypt_string(&php_cookies.to_string()).unwrap();
    let stored_session = |token: &str| {
        format!(
            r#"a:8:{{s:5:"token";s:64:"{token}";s:8:"username";s:9:"202301001";s:9:"user_info";a:0:{{}}s:7:"cookies";s:{}:"{sealed}";s:10:"login_time";s:{}:"{now}";s:13:"last_activity";s:{}:"{now}";s:10:"expires_at";s:{}:"{expires}";s:9:"is_active";b:1;}}"#,
            sealed.len(),
            now.to_string().len(),
            now.to_string().len(),
            expires.to_string().len(),
        )
    };
    let session_key = format!("shared-campus-{token}");
    insert(
        session_key.clone(),
        stored_session(&token),
        expires.as_second(),
    )
    .await;
    insert(
        format!("shared-campus-{expired_token}"),
        stored_session(&expired_token),
        now.as_second() - 1,
    )
    .await;
    for (key, value) in [
        (
            "portal_owner_dc20f22e6860917a20dea2ebee55a24bd0995b51bac249e29d0e87611e993df3",
            r#"s:24:"student_0123456789abcdef";"#,
        ),
        (
            "portal_snapshot_66753773d8053e0d5bd529f6ecad615d",
            r#"a:1:{s:4:"data";a:1:{s:7:"profile";a:5:{s:4:"nama";s:11:"Nama Contoh";s:5:"email";s:23:"private@example.invalid";s:2:"hp";s:12:"081234567890";s:12:"alamat_rumah";s:13:"Jalan Cempaka";s:7:"program";s:18:"Teknik Informatika";}}}"#,
        ),
        (
            "portal_snapshot_3c80557dbf9ddea95bda126c99157224",
            r#"a:1:{s:4:"data";a:1:{s:7:"classes";a:1:{i:0;a:1:{s:13:"lecturer_info";a:1:{s:4:"name";s:16:"Dosen LMS Contoh";}}}}}"#,
        ),
        (
            "portal_snapshot_cb3b065e0ca2bdef2359735020379848",
            r#"a:1:{s:4:"data";a:1:{s:7:"classes";a:1:{i:0;a:1:{s:13:"lecturer_name";s:15:"Dosen Kelas Uji";}}}}"#,
        ),
    ] {
        insert(key.to_owned(), value.to_owned(), expires.as_second()).await;
    }

    let session = manager.get_session(&token).await.unwrap().unwrap();
    assert_eq!(session.username, "202301001");
    assert_eq!(session.expires_at, expires);
    assert!(manager.validate_session(&token).await.unwrap());
    assert!(!manager.validate_session(&expired_token).await.unwrap());
    let connection = manager.connection(&token).await.unwrap().unwrap();
    dashboard()
        .and(header("cookie", "sid=php-demo-cookie"))
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(2)
        .mount(&server)
        .await;
    assert!(client.is_session_alive(&connection).await.unwrap());
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Alive
    );
    let context = RecordingContext::from_session(&token, &session, &connection).await;
    assert_eq!(context.names, ["Nama Contoh"]);
    assert_eq!(context.emails, ["private@example.invalid"]);
    assert_eq!(context.lecturers, ["Dosen LMS Contoh", "Dosen Kelas Uji"]);
    let sanitized = PortalResponseRecorder::sanitize(
        "<p>Nama Contoh 202301001 private@example.invalid 081234567890 Jalan Cempaka Dosen LMS Contoh Dosen Kelas Uji Teknik Informatika</p>",
        &context,
    ).unwrap();
    assert!(sanitized.contains("Teknik Informatika"));
    for private in [
        "Nama Contoh",
        "202301001",
        "private@example.invalid",
        "081234567890",
        "Jalan Cempaka",
        "Dosen LMS Contoh",
        "Dosen Kelas Uji",
    ] {
        assert!(!sanitized.contains(private));
    }
    let session_key = format!("php-test-{session_key}");
    db::query!("DELETE FROM cache WHERE key = {session_key}")
        .delete()
        .await
        .unwrap();
    assert!(manager.get_session(&token).await.unwrap().is_none());
}

#[laravel::test(app = portal_app)]
async fn reviewer_signin_serves_fixtures_without_campus_requests_or_password_retention(
    _app: Application,
) {
    let server = MockServer::start().await;
    let client = test_client_with_env(
        &server,
        [
            ("CAMPUS_AUTO_RELOGIN", "true"),
            ("PORTAL_REVIEWER_USERNAME", "  reviewer-example  "),
            ("PORTAL_REVIEWER_PASSWORD", " synthetic-review-secret "),
        ],
    );
    let manager = PortalSessionManager::new(client.clone());
    assert!(matches!(
        manager
            .create_session("reviewer-example", "synthetic-review-secret", true)
            .await,
        Err(PortalError::CredentialsRefused)
    ));
    let (token, session) = manager
        .create_session(" reviewer-example ", " synthetic-review-secret ", true)
        .await
        .unwrap();
    assert_eq!(session.username, "store-reviewer");
    assert_eq!(session.user_info["name"], "Mahasiswa Contoh");
    assert_eq!(session.user_info["nim"], "20990000001");
    assert!(serde_json::to_value(&session).unwrap()["encrypted_credentials"].is_null());
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Alive
    );

    let without_reviewer_config = PortalSessionManager::new(test_client(&server, false));
    let connection = without_reviewer_config
        .connection(&token)
        .await
        .unwrap()
        .unwrap();
    let (_, profile) = client.endpoint("profile").unwrap();
    let response = connection.get(profile).await.unwrap();
    assert!(response.text().await.unwrap().contains("20990000001"));
    let (_, referer) = client.endpoint("password_form").unwrap();
    let (_, submit) = client.endpoint("password_submit").unwrap();
    assert!(
        connection
            .post_form(submit, &referer, &Default::default())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let unknown = Url::parse(&format!("{}/unknown", server.uri())).unwrap();
    assert!(matches!(
        connection.get(unknown).await,
        Err(PortalError::Connection)
    ));
    assert!(manager.destroy_session(&token).await.unwrap());
    assert!(manager.connection(&token).await.unwrap().is_none());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[laravel::test(app = portal_app)]
async fn reviewer_config_does_not_shadow_a_nim_or_an_account_when_disabled(_app: Application) {
    let server = MockServer::start().await;
    login_page(&server, 2).await;
    login_post().expect(2).mount(&server).await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(2)
        .mount(&server)
        .await;
    for (username, password) in [("202301001", "different-password"), ("202301001", "")] {
        let client = test_client_with_env(
            &server,
            [
                ("PORTAL_REVIEWER_USERNAME", username),
                ("PORTAL_REVIEWER_PASSWORD", password),
            ],
        );
        let login = client
            .login("202301001", "synthetic-password")
            .await
            .unwrap();
        assert_eq!(login.user_info["name"], "Example Student");
        assert!(!login.connection.reviewer);
    }
}

async fn login_page(server: &MockServer, expected: u64) {
    Mock::given(method("GET"))
        .and(path("/portal/mahasiswa/"))
        .and(wiremock::matchers::query_param_is_missing("mod"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "prelogin=nonce; Path=/portal/")
                .set_body_string(PAGE),
        )
        .expect(expected)
        .mount(server)
        .await;
}

fn login_post() -> Mock {
    Mock::given(method("POST"))
        .and(path("/portal/mahasiswa/"))
        .and(query_param("mod", "loginact"))
        .and(query_param("type", "student"))
        .and(header("cookie", "prelogin=nonce"))
        .and(body_string_contains("csrf=fresh-csrf"))
        .and(body_string_contains("txt_username=202301001"))
        .and(body_string_contains("txt_password=synthetic-password"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("Dashboard Mahasiswa")
                .insert_header("set-cookie", "sid=first; Path=/portal/; HttpOnly"),
        )
}

fn dashboard() -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path("/portal/mahasiswa/"))
        .and(query_param("mod", "student"))
        .and(query_param("act", "dashboard"))
}

#[laravel::test(app = portal_app)]
async fn login_posts_the_discovered_form_and_keeps_cookies_isolated(_app: Application) {
    let server = MockServer::start().await;
    let client = test_client(&server, false);
    login_page(&server, 1).await;
    login_post().expect(1).mount(&server).await;
    dashboard()
        .and(header_exists("cookie"))
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/portal/check"))
        .and(header_exists("cookie"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/outside"))
        .and(|request: &wiremock::Request| !request.headers.contains_key("cookie"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let logged_in = client
        .login("202301001", "synthetic-password")
        .await
        .unwrap();
    assert_eq!(logged_in.user_info["name"], "Example Student");
    assert_eq!(logged_in.user_info["nim"], "202301001");
    assert_eq!(logged_in.user_info["department"], "Teknik Informatika");
    let base = Url::parse(&server.uri()).unwrap();
    let other = client
        .connect(super::cookies::PortalCookies::default())
        .unwrap();
    logged_in
        .connection
        .get(base.join("/portal/check").unwrap())
        .await
        .unwrap();
    assert_eq!(
        other.get(base.join("/portal/check").unwrap()).await.err(),
        Some(PortalError::Connection)
    );
    logged_in
        .connection
        .get(base.join("/outside").unwrap())
        .await
        .unwrap();
}

#[laravel::test(app = portal_app)]
async fn login_submits_fields_from_a_form_opened_between_table_rows(_app: Application) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/portal/mahasiswa/"))
        .and(wiremock::matchers::query_param_is_missing("mod"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"<title>Login</title><form action="?mod=cari"><input name="q"></form>
            <table><tr><td><input name="before"></td></tr>
            <form action="?mod=masuk" method="post"><input name="token" type="hidden" value="abc">
            <tr><td><input name="txt_username"></td></tr>
            <tr><td><input name="txt_password" type="password"></td></tr></form>
            <tr><td><form action="?mod=other"><input name="other"></form></td></tr>
            <tr><td><input name="after"></td></tr></table>"#,
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(query_param("mod", "masuk"))
        .and(wiremock::matchers::body_string(
            "token=abc&txt_password=synthetic-password&txt_username=202301001",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string("Dashboard Mahasiswa"))
        .expect(1)
        .mount(&server)
        .await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    assert!(
        test_client(&server, false)
            .login("202301001", "synthetic-password")
            .await
            .is_ok()
    );
}

#[laravel::test(app = portal_app)]
async fn login_ignores_same_name_input_after_table_form_closes(_app: Application) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/portal/mahasiswa/"))
        .and(wiremock::matchers::query_param_is_missing("mod"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"<title>Login</title><table><tr><td>Login Mahasiswa</td></tr>
            <form action="?mod=loginact" method="post">
            <input name="token" type="hidden" value="inside">
            <tr><td><input name="txt_username"><input name="txt_password" type="password"></td></tr>
            </form><tr><td><input name="token" type="hidden" value="outside"></td></tr></table>"#,
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(query_param("mod", "loginact"))
        .and(wiremock::matchers::body_string(
            "token=inside&txt_password=synthetic-password&txt_username=202301001",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string("Dashboard Mahasiswa"))
        .expect(1)
        .mount(&server)
        .await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        test_client(&server, false)
            .login("202301001", "synthetic-password")
            .await
            .unwrap()
            .user_info["nim"],
        "202301001"
    );
}

#[laravel::test(app = portal_app)]
async fn follows_session_loading_refresh_then_confirms_dashboard(_app: Application) {
    let server = MockServer::start().await;
    login_page(&server, 1).await;
    Mock::given(method("POST")).and(query_param("mod", "loginact"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"<title>Session Loading</title><meta http-equiv="refresh" content="0; URL=/portal/finish?step=1&amp;next=2">"#))
        .expect(1).mount(&server).await;
    Mock::given(method("GET"))
        .and(path("/portal/finish"))
        .and(query_param("next", "2"))
        .and(header("cookie", "prelogin=nonce"))
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    assert!(
        test_client(&server, false)
            .login("202301001", "synthetic-password")
            .await
            .is_ok()
    );
}

#[laravel::test(app = portal_app)]
async fn same_origin_redirects_keep_login_form_and_cookie_state(_app: Application) {
    let server = MockServer::start().await;
    login_page(&server, 1).await;
    Mock::given(method("POST"))
        .and(query_param("mod", "loginact"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "/portal/login-redirect")
                .insert_header("set-cookie", "prelogin=redirected; Path=/portal/"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/portal/login-redirect"))
        .and(header("cookie", "prelogin=redirected"))
        .and(body_string_contains("txt_password=synthetic-password"))
        .respond_with(
            ResponseTemplate::new(303)
                .insert_header("location", "/portal/student")
                .insert_header("set-cookie", "prelogin=confirmed; Path=/portal/"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/portal/student"))
        .and(header("cookie", "prelogin=confirmed"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Welcome"))
        .expect(1)
        .mount(&server)
        .await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    assert!(
        test_client(&server, false)
            .login("202301001", "synthetic-password")
            .await
            .is_ok()
    );
}

#[laravel::test(app = portal_app)]
async fn refuses_to_send_a_login_form_or_redirect_off_origin(_app: Application) {
    let portal = MockServer::start().await;
    let outside = MockServer::start().await;
    Mock::given(path("/external"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&outside)
        .await;
    let outside_url = format!("{}/external", outside.uri());
    let page = Mock::given(method("GET")).and(path("/portal/mahasiswa/"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!(
            r#"<form action="{outside_url}"><input name="txt_username"><input name="txt_password" type="password"></form>"#
        ))).expect(1).mount_as_scoped(&portal).await;
    let client = test_client(&portal, false);
    assert_eq!(
        client.login("202301001", "synthetic-password").await.err(),
        Some(PortalError::InvalidUrl)
    );
    drop(page);
    login_page(&portal, 1).await;
    Mock::given(method("POST"))
        .and(query_param("mod", "loginact"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", outside_url.as_str()))
        .expect(1)
        .mount(&portal)
        .await;
    assert_eq!(
        client.login("202301001", "synthetic-password").await.err(),
        Some(PortalError::InvalidUrl)
    );
}

#[laravel::test(app = portal_app)]
async fn static_file_requests_cannot_follow_redirects_to_portal_actions(_app: Application) {
    let server = MockServer::start().await;
    let client = test_client(&server, false);
    let connection = client
        .connect(super::cookies::PortalCookies::default())
        .unwrap();
    Mock::given(method("GET"))
        .and(path("/portal/files/soal/exam.pdf"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "/portal/files/soal/replacement.pdf"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let file = Mock::given(method("GET"))
        .and(path("/portal/files/soal/replacement.pdf"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Test PDF"))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    assert_eq!(
        connection
            .get_campus_file("files/soal/exam.pdf")
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "Test PDF"
    );
    drop(file);
    Mock::given(method("GET"))
        .and(path("/portal/files/soal/replacement.pdf"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "/portal/mahasiswa/?mod=logout"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(query_param("mod", "logout"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    assert_eq!(
        connection
            .get_campus_file("files/soal/replacement.pdf")
            .await
            .err(),
        Some(PortalError::InvalidUrl)
    );
}

#[laravel::test(app = portal_app)]
async fn distinguishes_password_refusal_from_unreadable_login_and_connection_failure(
    _app: Application,
) {
    let server = MockServer::start().await;
    login_page(&server, 3).await;
    let client = test_client(&server, false);
    for (template, expected) in [
        (
            ResponseTemplate::new(200).set_body_string(LOGIN_FORM),
            PortalError::CredentialsRefused,
        ),
        (
            ResponseTemplate::new(200).set_body_string("<title>Under maintenance</title>"),
            PortalError::LoginUnconfirmed,
        ),
        (ResponseTemplate::new(503), PortalError::Connection),
    ] {
        let _mock = Mock::given(method("POST"))
            .and(query_param("mod", "loginact"))
            .respond_with(template)
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        assert_eq!(
            client.login("202301001", "synthetic-password").await.err(),
            Some(expected)
        );
    }
}

#[laravel::test(app = portal_app)]
async fn keep_alive_persists_rotated_cookies_and_does_not_touch_idle_expiry(_app: Application) {
    let server = MockServer::start().await;
    login_page(&server, 1).await;
    login_post().expect(1).mount(&server).await;
    let success = dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    let client = test_client(&server, true);
    let manager = PortalSessionManager::new(client);
    let (token, before) = manager
        .create_session("202301001", "synthetic-password", true)
        .await
        .unwrap();
    drop(success);
    let ping = dashboard()
        .and(header_exists("cookie"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(DASHBOARD)
                .insert_header("set-cookie", "sid=rotated; Path=/portal/"),
        )
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Alive
    );
    drop(ping);
    let stored = manager.get_session(&token).await.unwrap().unwrap();
    assert_eq!(stored.expires_at, before.expires_at);
    assert_eq!(stored.last_activity, before.last_activity);
    let connection = manager.connection(&token).await.unwrap().unwrap();
    assert!(
        connection
            .cookies
            .values()
            .iter()
            .any(|cookie| cookie == "rotated")
    );
    let cache = serde_json::to_string(&stored).unwrap();
    assert!(!cache.contains("synthetic-password"));
    assert!(!cache.contains("rotated"));
}

#[laravel::test(app = portal_app)]
async fn relogin_swaps_the_connection_under_the_same_token_but_logout_removes_it(
    _app: Application,
) {
    let server = MockServer::start().await;
    login_page(&server, 2).await;
    let first = login_post().expect(1).mount_as_scoped(&server).await;
    let healthy = dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    let manager = PortalSessionManager::new(test_client(&server, true));
    let (token, before) = manager
        .create_session("202301001", "synthetic-password", true)
        .await
        .unwrap();
    drop(first);
    drop(healthy);

    let expired = dashboard()
        .and(header_exists("cookie"))
        .respond_with(ResponseTemplate::new(200).set_body_string(LOGIN_FORM))
        .expect(1)
        .up_to_n_times(1)
        .mount_as_scoped(&server)
        .await;
    Mock::given(method("POST"))
        .and(query_param("mod", "loginact"))
        .and(header("cookie", "prelogin=nonce"))
        .and(body_string_contains("txt_password=synthetic-password"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("welcome")
                .insert_header("set-cookie", "sid=second; Path=/portal/"),
        )
        .expect(1)
        .mount(&server)
        .await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Relogged
    );
    drop(expired);
    assert_eq!(
        manager
            .get_session(&token)
            .await
            .unwrap()
            .unwrap()
            .expires_at,
        before.expires_at
    );
    assert!(
        manager
            .connection(&token)
            .await
            .unwrap()
            .unwrap()
            .cookies
            .values()
            .iter()
            .any(|value| value == "second")
    );
    Mock::given(method("GET"))
        .and(query_param("mod", "logout"))
        .and(header_exists("cookie"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    assert!(manager.destroy_session(&token).await.unwrap());
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Missing
    );
}

#[laravel::test(app = portal_app)]
async fn keep_alive_leaves_transient_failures_retryable_and_expires_a_session_without_credentials(
    _app: Application,
) {
    let server = MockServer::start().await;
    login_page(&server, 1).await;
    login_post().expect(1).mount(&server).await;
    let success = dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    let manager = PortalSessionManager::new(test_client(&server, true));
    let (token, _) = manager
        .create_session("202301001", "synthetic-password", true)
        .await
        .unwrap();
    drop(success);
    manager.forget_stored_credentials(&token).await.unwrap();
    let unavailable = dashboard()
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    assert_eq!(
        manager.keep_alive(&token).await,
        Err(PortalError::Connection)
    );
    assert!(
        manager
            .get_session(&token)
            .await
            .unwrap()
            .unwrap()
            .is_active
    );
    drop(unavailable);
    let _expired = dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(LOGIN_FORM))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Expired
    );
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Inactive
    );
    assert!(manager.connection(&token).await.unwrap().is_none());
}

#[laravel::test(app = portal_app)]
async fn expired_local_idle_session_does_not_ping_upstream(_app: Application) {
    let server = MockServer::start().await;
    login_page(&server, 1).await;
    login_post().expect(1).mount(&server).await;
    dashboard()
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(&server)
        .await;
    let mut client = test_client(&server, true);
    std::sync::Arc::get_mut(&mut client.config)
        .unwrap()
        .session_idle_timeout = 0;
    let manager = PortalSessionManager::new(client);
    let (token, _) = manager
        .create_session("202301001", "synthetic-password", true)
        .await
        .unwrap();
    assert_eq!(
        manager.keep_alive(&token).await.unwrap(),
        KeepAliveOutcome::Idle
    );
    assert!(!manager.validate_session(&token).await.unwrap());
}

#[laravel::test(app = portal_app)]
async fn credentials_decrypt_with_php_serialization_and_reject_wrong_lengths(_app: Application) {
    let json =
        r#"{"username":"202301001","password":"sintétik\";","created_at":"2026-01-01T00:00:00Z"}"#;
    let serialized = format!("s:{}:\"{json}\";", json.len());
    let encrypted = crypt::encrypt_string(&serialized).unwrap();
    let credentials = Credentials::decrypt(&encrypted).unwrap();
    assert_eq!(credentials.username, "202301001");
    assert_eq!(credentials.password, "sintétik\";");
    let resealed = credentials.encrypt().unwrap();
    assert_eq!(crypt::decrypt_string(&resealed).unwrap(), serialized);
    assert_eq!(unwrap_php_serialized_string(r#"s:2:"é";"#).unwrap(), "é");
    for malformed in [
        r#"s:1:"é";"#,
        r#"a:0:{}"#,
        r#"s:+1:"x";"#,
        r#"s:1:"x";junk"#,
        r#"s:99999999999999999999999999:"";"#,
    ] {
        assert_eq!(
            unwrap_php_serialized_string(malformed),
            Err(PortalError::InvalidCredentialsPayload)
        );
    }
}

#[test]
fn url_allowlist_guards_origin_and_canonicalizes_static_files() {
    let config = PortalConfig::from_env(&Env::default());
    let guard = PortalUrlGuard::new(&config).unwrap();
    let base = Url::parse(&config.base_url).unwrap();
    let reference = base.join("/portal/mahasiswa/?old=value").unwrap();
    let action = guard
        .resolve("?mod=loginact&amp;type=student", &reference)
        .unwrap();
    assert_eq!(action.query(), Some("mod=loginact&type=student"));
    for url in [
        "//outside.invalid/path",
        "http://my.cic.ac.id/",
        "https://user@my.cic.ac.id/",
        "https://my.cic.ac.id:999/",
    ] {
        assert_eq!(guard.resolve(url, &reference), Err(PortalError::InvalidUrl));
    }
    let file = guard
        .assert_campus_file_url("../files/modul/../soal/Ujian Satu.pdf#page=2")
        .unwrap();
    assert_eq!(file.path(), "/portal/files/soal/Ujian%20Satu.pdf");
    for url in [
        "files/soal/notes.pdf?mod=logout",
        "files/soal/x.php.pdf",
        "files/%252e%252e/sipandai/index.php",
        "files/soal/..%5c..%5csipandai%5cindex.php",
        "https://outside.invalid/portal/files/soal/x.pdf",
    ] {
        assert!(guard.campus_file_url(url).is_none());
    }
}

#[test]
fn fetch_policy_is_local_and_nesting_never_removes_freshness_or_increases_delay() {
    let policy = PortalFetchPolicy::new(&PortalConfig::from_env(&Env::default()));
    let shorter = policy
        .with_fresh(true)
        .with_request_delay(Duration::from_millis(250));
    let nested = shorter
        .with_fresh(false)
        .with_request_delay(Duration::from_millis(500));
    assert!(nested.forces_fresh());
    assert_eq!(nested.request_delay(), Duration::from_millis(250));
    assert!(!policy.forces_fresh());
    assert_eq!(policy.request_delay(), Duration::from_secs(1));
}

#[test]
fn recorder_is_opt_in_and_sanitizes_html_before_writing() {
    let target = tempfile::tempdir().unwrap();
    let mut config = PortalConfig::from_env(&Env::default());
    config.debug.capture_path = target.path().display().to_string();
    let ctx = RecordingContext {
        names: vec!["Example Student".to_owned()],
        student_ids: vec!["202301001".to_owned()],
        emails: vec!["real@example.org".to_owned()],
        uploaded_file_names: vec!["My Work.pdf".to_owned()],
        secrets: vec!["private-session".to_owned()],
        ..RecordingContext::default()
    };
    let html = r#"<table><tr><th>Dosen</th><th>Kelas</th></tr><tr><td>Lecturer Name, M.Kom.</td><td>A</td></tr></table>
        <input name="csrf_token" value="unexpected-secret"><input name="control_id" value="17">
        <p><strong>Example</strong> Student 202301001 real@example.org +6281234567890</p>
        <a href="files/My%20Work.pdf?PHPSESSID=private-session">My Work.pdf</a>
        <script>const data = "unidentified-secret";</script>"#;
    assert!(
        PortalResponseRecorder::new(&config, false)
            .record("assignment", html, &ctx)
            .is_none()
    );
    config.debug.record_action_responses = true;
    assert!(!PortalResponseRecorder::new(&config, true).is_enabled());
    config.debug.allow_in_production = true;
    let recorder = PortalResponseRecorder::new(&config, true);
    assert!(
        recorder
            .record("assignment", html, &RecordingContext::default())
            .is_none()
    );
    assert!(recorder.record("assignment", "", &ctx).is_none());
    let output = recorder.record("../Assignment", html, &ctx).unwrap();
    assert_eq!(output.parent().unwrap(), target.path().join("assignment"));
    let sanitized = fs::read_to_string(output).unwrap();
    for sensitive in [
        "Example",
        "Student",
        "202301001",
        "real@example.org",
        "6281234567890",
        "My Work",
        "My%20Work",
        "private-session",
        "unexpected-secret",
        "unidentified-secret",
        "Lecturer Name",
    ] {
        assert!(
            !sanitized.contains(sensitive),
            "did not sanitize {sensitive}"
        );
    }
    for value in [
        "MAHASISWA UJI",
        "20990000001",
        "mahasiswa@example.test",
        "berkas-unggahan.pdf",
        "SANITIZED_TOKEN",
        "Dosen Uji A, M.Kom.",
        "value=\"17\"",
        "<table>",
    ] {
        assert!(sanitized.contains(value), "missing {value}");
    }
    config.debug.capture_path = target.path().join("not-a-directory").display().to_string();
    fs::write(&config.debug.capture_path, "").unwrap();
    assert!(
        PortalResponseRecorder::new(&config, false)
            .record("assignment", html, &ctx)
            .is_none()
    );
}
