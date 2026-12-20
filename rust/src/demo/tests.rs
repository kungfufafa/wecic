use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use laravel::Application;
use laravel::testing::prelude::*;
use reqwest::{Method, Url, header};
use serde_json::json;

use super::{Mode, PortalConfig};
use crate::portal::{PortalClient, PortalError, PortalSessionManager};

fn mode_app(environment: &str, demo: &str) -> Application {
    crate::testing::configure()
        .with_envs([("APP_ENV", environment), ("PORTAL_DEMO", demo)])
        .create()
}

fn demo_app() -> Application {
    mode_app("local", "true")
}

fn e2e_app() -> Application {
    mode_app("e2e", "true")
}

fn client(app: &Application) -> PortalClient {
    PortalClient::new(app.config().section::<PortalConfig>().clone()).unwrap()
}

#[laravel::test(app = crate::testing::create)]
async fn helpers_are_absent_in_other_environments() {
    for (environment, flag) in [
        ("local", "false"),
        ("production", "true"),
        ("staging", "true"),
        ("testing", "true"),
    ] {
        let app = mode_app(environment, flag);
        app.post("/__demo/session").await.assert_not_found();
        app.post("/__e2e/session").await.assert_not_found();
        app.delete("/__e2e/session").await.assert_not_found();
    }
}

#[laravel::test(app = demo_app)]
async fn demo_requires_csrf_and_returns_the_expected_browser_responses(app: Application) {
    app.post("/__e2e/session").await.assert_not_found();
    app.post("/__demo/session")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(403)
        .assert_header("x-csrf-error", "token-mismatch");
    let first = app
        .post("/__demo/session")
        .with_session(json!({"_token": "example"}))
        .header("sec-fetch-site", "cross-site")
        .header("x-csrf-token", "example")
        .await;
    first.assert_redirect_to("/dashboard");
    let first_token = first
        .session("campus_session_token")
        .unwrap()
        .as_str()
        .unwrap();

    let response = app
        .post("/__demo/session")
        .with_cookies_from(&first)
        .with_session(json!({"_token": "example"}))
        .header("sec-fetch-site", "cross-site")
        .header("x-csrf-token", "example")
        .header("accept", "application/json")
        .await;
    response
        .assert_created()
        .assert_json_path("user_info.name", "Mahasiswa Contoh")
        .assert_json_path("user_info.nim", "20990000001")
        .assert_session_has(
            "campus_user_info",
            json!({"name": "Mahasiswa Contoh", "nim": "20990000001"}),
        )
        .assert_session_has("campus_offline", false)
        .assert_session_has("campus_offline_reconnect", serde_json::Value::Null);

    let token = response
        .session("campus_session_token")
        .unwrap()
        .as_str()
        .unwrap();
    let sessions = PortalSessionManager::new(client(&app));
    assert_ne!(token, first_token);
    assert!(sessions.get_session(first_token).await.unwrap().is_none());
    assert!(sessions.validate_session(token).await.unwrap());
    let campus = sessions.get_session(token).await.unwrap().unwrap();
    assert_eq!(campus.username, "demo-mahasiswa");
    assert_eq!(
        campus.laravel_session_id.as_deref(),
        response.json()["session_id"].as_str()
    );
    let connection = sessions.connection(token).await.unwrap().unwrap();
    let config = app.config().section::<PortalConfig>();
    let dashboard = Url::parse(&config.endpoints["dashboard"].url).unwrap();
    assert_eq!(
        connection
            .get(dashboard)
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        include_str!("../../../tests/Fixtures/portal/student_dashboard_raw.html")
    );
    assert_eq!(config.request_delay, 0);
    assert_eq!(config.scraping.max_retries, 1);
    assert_eq!(config.scraping.retry_delay, 0);
}

#[laravel::test(app = e2e_app)]
async fn e2e_requires_exact_loopback_and_not_csrf(app: Application) {
    app.post("/__demo/session").await.assert_not_found();
    for ip in [
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)),
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        IpAddr::V6(Ipv4Addr::LOCALHOST.to_ipv6_mapped()),
    ] {
        app.post("/__e2e/session")
            .with_ip(ip)
            .header("x-forwarded-for", "127.0.0.1")
            .await
            .assert_not_found();
        app.delete("/__e2e/session")
            .with_ip(ip)
            .await
            .assert_not_found();
    }
    app.post("/__e2e/session")
        .with_ip(Ipv6Addr::LOCALHOST)
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_created()
        .assert_json_path("user_info.name", "Mahasiswa E2E")
        .assert_json_path("user_info.nim", "e2e-mahasiswa");
    app.delete("/__e2e/session")
        .with_ip(Ipv4Addr::LOCALHOST)
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_no_content();
}

#[laravel::test(app = e2e_app)]
async fn e2e_replaces_then_destroys_the_browser_and_portal_sessions(app: Application) {
    let first = app
        .post("/__e2e/session")
        .with_ip(Ipv4Addr::LOCALHOST)
        .await;
    first.assert_created();
    let first_token = first
        .session("campus_session_token")
        .unwrap()
        .as_str()
        .unwrap();
    let sessions = PortalSessionManager::new(client(&app));
    let campus = sessions.get_session(first_token).await.unwrap().unwrap();
    assert_eq!(campus.username, "e2e-mahasiswa");
    assert_eq!(
        campus.laravel_session_id.as_deref(),
        first.json()["session_id"].as_str()
    );
    assert!(sessions.validate_session(first_token).await.unwrap());

    let second = app
        .post("/__e2e/session")
        .with_ip(Ipv4Addr::LOCALHOST)
        .with_cookies_from(&first)
        .await;
    second.assert_created();
    let second_token = second
        .session("campus_session_token")
        .unwrap()
        .as_str()
        .unwrap();
    assert_ne!(first.json()["session_id"], second.json()["session_id"]);
    assert_ne!(first_token, second_token);
    assert!(sessions.get_session(first_token).await.unwrap().is_none());
    assert!(sessions.get_session(second_token).await.unwrap().is_some());

    app.delete("/__e2e/session")
        .with_ip(Ipv4Addr::LOCALHOST)
        .with_cookies_from(&second)
        .await
        .assert_no_content()
        .assert_session_missing("campus_session_token")
        .assert_session_missing("campus_user_info");
    assert!(sessions.get_session(second_token).await.unwrap().is_none());
}

#[laravel::test(app = e2e_app)]
async fn e2e_portal_refuses_to_send(app: Application) {
    struct NoDns;
    impl reqwest::dns::Resolve for NoDns {
        fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            panic!("e2e must not resolve {name:?}");
        }
    }
    let client = client(&app)
        .configure_transport(|builder| builder.no_proxy().dns_resolver(Arc::new(NoDns)));
    assert!(matches!(
        client.login("e2e-mahasiswa", "unused").await,
        Err(PortalError::Connection)
    ));
}

#[laravel::test(app = demo_app)]
async fn demo_fixtures_match_pages_ids_and_refuse_unknown_requests(app: Application) {
    let config = app.config().section::<PortalConfig>();
    let client = client(&app);
    for (endpoint, param, expected) in [
        (
            "student_announcement",
            ("page", "1"),
            "student_announcement_page1_raw.html",
        ),
        (
            "student_announcement",
            ("page", "4"),
            "student_announcement_page2_raw.html",
        ),
        (
            "exam_upload_form",
            ("id", "99001"),
            "demo/exam_detail_99001.html",
        ),
        (
            "exam_upload_form",
            ("id", "../profile"),
            "real/exam_detail_9496.html",
        ),
    ] {
        let endpoint = &config.endpoints[endpoint];
        let mut url = Url::parse(&endpoint.url).unwrap();
        url.set_query(None);
        url.query_pairs_mut()
            .extend_pairs(&endpoint.default_query)
            .append_pair(param.0, param.1);
        let request = reqwest::Request::new(Method::GET, url.clone());
        let response = Mode::Demo
            .respond(config, client.guard(), &request)
            .await
            .unwrap();
        assert_eq!(response.url(), &url);
        let expected = std::fs::read_to_string(
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../tests/Fixtures/portal"
            ))
            .join(expected),
        )
        .unwrap();
        assert_eq!(response.text().await.unwrap(), expected);
    }
    assert!(matches!(
        client.login("demo-mahasiswa", "unused").await,
        Err(PortalError::Connection)
    ));
}

#[laravel::test(app = demo_app)]
async fn demo_multipart_write_uses_the_portal_fixture(app: Application) {
    let client = client(&app);
    let params = [("courses_id", "998"), ("id", "887"), ("pertemuan", "6")];
    let (_, form_url) = client
        .endpoint_with_params("assignment_form", &params)
        .unwrap();
    let (_, submit_url) = client
        .endpoint_with_params("assignment_submit", &params)
        .unwrap();
    let sessions = PortalSessionManager::new(client);
    let (token, _) = sessions
        .create_sandbox_session(Mode::Demo, "demo-multipart".into())
        .await
        .unwrap();
    let connection = sessions.connection(&token).await.unwrap().unwrap();
    let file = reqwest::multipart::Part::bytes(b"example".to_vec()).file_name("answer.pdf");
    let form = reqwest::multipart::Form::new().part("data[tugas]", file);
    connection
        .post_multipart(
            submit_url,
            &form_url,
            form,
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap();
    let page = connection
        .get(form_url)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("998-6-20990000001-demo.pdf"));
}

#[laravel::test(app = demo_app)]
async fn demo_assignment_upload_and_delete_update_only_the_fixture(app: Application) {
    let config = app.config().section::<PortalConfig>();
    let client = client(&app);
    let mut form_url = Url::parse(&config.endpoints["assignment_form"].url).unwrap();
    form_url.query_pairs_mut().extend_pairs([
        ("courses_id", "999"),
        ("id", "888"),
        ("pertemuan", "7"),
    ]);
    let form = reqwest::Request::new(Method::GET, form_url.clone());
    let submission = "999-7-20990000001-demo.pdf";
    let before = Mode::Demo
        .respond(config, client.guard(), &form)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!before.contains(submission));

    let mut upload = reqwest::Request::new(
        Method::POST,
        Url::parse(&config.endpoints["assignment_submit"].url).unwrap(),
    );
    upload
        .headers_mut()
        .insert(header::REFERER, form_url.as_str().parse().unwrap());
    Mode::Demo
        .respond(config, client.guard(), &upload)
        .await
        .unwrap();
    let after = Mode::Demo
        .respond(config, client.guard(), &form)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(after.contains(submission));
    assert!(after.contains("jobdel&amp;id=999&amp;idx=888&amp;pertemuan=7"));

    let mut delete_url = Url::parse(&config.endpoints["assignment_delete"].url).unwrap();
    delete_url
        .query_pairs_mut()
        .extend_pairs([("id", "999"), ("idx", "888"), ("pertemuan", "7")]);
    let delete = reqwest::Request::new(Method::GET, delete_url);
    Mode::Demo
        .respond(config, client.guard(), &delete)
        .await
        .unwrap();
    let after_delete = Mode::Demo
        .respond(config, client.guard(), &form)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(after_delete, before);
}

#[laravel::test(app = demo_app)]
async fn demo_generates_campus_downloads_and_head_has_no_body(app: Application) {
    let config = app.config().section::<PortalConfig>();
    let client = client(&app);
    let url = Url::parse(&format!(
        "{}/portal/files/modul/sample.pdf",
        config.base_url
    ))
    .unwrap();
    let get = reqwest::Request::new(Method::GET, url.clone());
    let response = Mode::Demo
        .respond(config, client.guard(), &get)
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"sample.pdf\""
    );
    let length = response.headers()[header::CONTENT_LENGTH].clone();
    let body = response.bytes().await.unwrap();
    assert!(
        pdf_extract::extract_text_from_mem(&body)
            .unwrap()
            .contains("sample.pdf")
    );
    let head = reqwest::Request::new(Method::HEAD, url);
    let response = Mode::Demo
        .respond(config, client.guard(), &head)
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CONTENT_LENGTH], length);
    assert!(response.bytes().await.unwrap().is_empty());
}
