use std::collections::BTreeMap;
use std::sync::LazyLock;

use laravel::http::{Json, Request, Response};
use laravel::session::Session;
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};

use super::{auth, forget_campus, portal_client, token};
use crate::config::portal::PortalConfig;
use crate::demo::Mode;
use crate::extractors::ensure_not_login;
use crate::http::middleware::error_envelope;
use crate::http::requests::{FormRequest, PortalPasswordChangeRequest, RequestContext};
use crate::portal::{PortalClient, PortalConnection, PortalError, PortalSessionManager};
use crate::snapshots::{OfflineAccess, SnapshotError};

const CURRENT: &[&str] = &[
    "data[passwordold]",
    "passwordold",
    "old_password",
    "password_old",
    "current_password",
];
const NEW: &[&str] = &["data[password]", "password", "new_password"];
const CONFIRM: &[&str] = &[
    "data[konfirm]",
    "konfirm",
    "password_confirmation",
    "confirm_password",
    "new_password_confirmation",
];

pub(crate) async fn inspect(session: Session) -> Response {
    let Some(token) = token(&session) else {
        return auth::failure(401, auth::MISSING, false);
    };
    match load(&token).await {
        Ok(page) => {
            let fields = page.fields.iter().map(|(name, field)| (name, json!({
                "type": field.kind, "has_value": !field.value.is_empty(), "required": field.required
            }))).collect::<BTreeMap<_, _>>();
            auth::success(
                "Password form metadata retrieved successfully",
                true,
                Some(json!({
                    "action_url": page.action.as_str(),
                    "method": "POST",
                    "password_fields": page.password_fields,
                    "fields": fields,
                    "extracted_at": laravel::now().timestamp().to_string(),
                })),
            )
        }
        Err(error) => failure(&session, error, "Gagal memuat form ubah password."),
    }
}

pub(crate) async fn change(session: Session, mut request: Request) -> laravel::Result<Response> {
    let Some(token) = token(&session) else {
        return Ok(auth::failure(401, auth::MISSING, false));
    };
    request.load_input().await?;
    let form = match PortalPasswordChangeRequest::validate_json(
        request.parse()?,
        &RequestContext {
            has_campus_session_token: true,
            ..RequestContext::default()
        },
    ) {
        Ok(form) => form,
        Err(error) => return Ok(Response::new(Json(error.api_body())).with_status(error.status())),
    };
    match submit(&token, form).await {
        Ok((success, simulated)) => {
            let message = if simulated && success {
                "Password berhasil diubah (mode demo: password akun ini tetap sama)"
            } else if success {
                "Password berhasil diubah."
            } else {
                "Perubahan password tidak dikonfirmasi oleh portal kampus."
            };
            let mut body = error_envelope(message, true);
            body["success"] = json!(success);
            body["data"] = Value::Null;
            body["status"] = json!(if success { "success" } else { "error" });
            if simulated {
                body["meta"]["simulated"] = json!(true);
            }
            Ok(Response::new(Json(body)).with_status(if success { 200 } else { 422 }))
        }
        Err(SnapshotError::Portal(error)) => {
            Ok(failure(&session, error, "Gagal mengubah password."))
        }
        Err(error) => {
            laravel::report(laravel::Error::new(503, error));
            Ok(auth::failure(
                503,
                "Password kampus sudah diubah, tetapi akses offline belum dapat diperbarui.",
                true,
            ))
        }
    }
}

fn failure(session: &Session, error: PortalError, message: &str) -> Response {
    if error == PortalError::SessionExpired {
        forget_campus(session);
        return auth::failure(401, auth::ENDED, false);
    }
    auth::failure(500, message, true)
}

struct PasswordPage {
    manager: PortalSessionManager,
    connection: PortalConnection,
    referer: Url,
    action: Url,
    fields: BTreeMap<String, FormField>,
    password_fields: [String; 3],
    simulated: bool,
    offline: OfflineAccess,
}

struct FormField {
    kind: String,
    value: String,
    required: bool,
}

fn form_fields(form: ElementRef<'_>) -> BTreeMap<String, FormField> {
    static FIELDS: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse("input[name], textarea[name], select[name]").unwrap());
    let controls: Vec<_> = if form.child_elements().next().is_none()
        && form
            .parent()
            .and_then(ElementRef::wrap)
            .is_some_and(|parent| {
                matches!(
                    parent.value().name(),
                    "table" | "tbody" | "thead" | "tfoot" | "tr"
                )
            }) {
        std::iter::successors(Some(form), |node| node.parent().and_then(ElementRef::wrap))
            .take_while(|node| node.value().name() != "table")
            .flat_map(|node| node.next_siblings())
            .flat_map(|sibling| sibling.descendants())
            .filter_map(ElementRef::wrap)
            .take_while(|node| node.value().name() != "form")
            .filter(|node| FIELDS.matches(node))
            .collect()
    } else {
        form.select(&FIELDS).collect()
    };
    controls
        .into_iter()
        .filter_map(|element| {
            let element = element.value();
            let name = element.attr("name")?.trim();
            let kind = element
                .attr("type")
                .unwrap_or(if element.name() == "select" {
                    "select"
                } else {
                    "text"
                })
                .to_ascii_lowercase();
            if name.is_empty() || matches!(kind.as_str(), "submit" | "button" | "reset" | "file") {
                return None;
            }
            Some((
                name.to_owned(),
                FormField {
                    kind,
                    value: element.attr("value").unwrap_or_default().to_owned(),
                    required: element.attr("required").is_some(),
                },
            ))
        })
        .collect()
}

async fn load(token: &str) -> Result<PasswordPage, PortalError> {
    let client = portal_client()?;
    load_with_client(token, client).await
}

async fn load_with_client(token: &str, client: PortalClient) -> Result<PasswordPage, PortalError> {
    let (_, form_url) = client.endpoint("password_form")?;
    let (_, submit_url) = client.endpoint("password_submit")?;
    let manager = PortalSessionManager::new(client.clone());
    let campus = manager
        .get_session(token)
        .await?
        .ok_or(PortalError::SessionExpired)?;
    let simulated = campus.is_reviewer()
        || (Mode::current() == Some(Mode::Demo) && campus.laravel_session_id.is_some());
    let connection = manager
        .connection(token)
        .await?
        .ok_or(PortalError::SessionExpired)?;
    let response = connection.get(form_url).await?;
    let referer = response.url().clone();
    let html = response.text().await.map_err(|_| PortalError::Connection)?;
    ensure_not_login(&html).map_err(|_| PortalError::SessionExpired)?;

    static FORMS: LazyLock<Selector> = LazyLock::new(|| Selector::parse("form").unwrap());
    let document = Html::parse_document(&html);
    for form in document.select(&FORMS) {
        let fields = form_fields(form);
        let field_name = |aliases: &[&str]| {
            aliases
                .iter()
                .find_map(|alias| fields.get_key_value(*alias).map(|(name, _)| name.clone()))
        };
        let (Some(current), Some(new), Some(confirm)) =
            (field_name(CURRENT), field_name(NEW), field_name(CONFIRM))
        else {
            continue;
        };
        if !form
            .value()
            .attr("method")
            .unwrap_or("POST")
            .eq_ignore_ascii_case("POST")
        {
            return Err(PortalError::InvalidResponse);
        }
        let action = match form
            .value()
            .attr("action")
            .filter(|action| !action.trim().is_empty())
        {
            Some(action) => client.guard().resolve(action, &referer)?,
            None => submit_url,
        };
        let config = laravel::config();
        return Ok(PasswordPage {
            offline: OfflineAccess::new(
                config.section::<PortalConfig>().clone(),
                manager.clone(),
                config.app.key.as_deref(),
            ),
            manager,
            connection,
            referer,
            action,
            fields,
            password_fields: [current, new, confirm],
            simulated,
        });
    }
    Err(PortalError::InvalidResponse)
}

async fn submit(
    token: &str,
    form: PortalPasswordChangeRequest,
) -> Result<(bool, bool), SnapshotError> {
    let page = load(token).await?;
    submit_page(token, page, form).await
}

async fn submit_page(
    token: &str,
    page: PasswordPage,
    form: PortalPasswordChangeRequest,
) -> Result<(bool, bool), SnapshotError> {
    let mut fields = page
        .fields
        .into_iter()
        .map(|(name, field)| (name, field.value))
        .collect::<BTreeMap<_, _>>();
    let new_password = form.new_password;
    fields.extend(page.password_fields.into_iter().zip([
        form.current_password,
        new_password.clone(),
        form.new_password_confirmation,
    ]));
    let html = page
        .connection
        .post_form(page.action, &page.referer, &fields)
        .await?
        .text()
        .await
        .map_err(|_| PortalError::Connection)?;
    ensure_not_login(&html).map_err(|_| PortalError::SessionExpired)?;
    let success = change_confirmed(&html);
    if success && !page.simulated {
        let _ = page.manager.forget_stored_credentials(token).await;
        if page.offline.enabled() || page.offline.background_configured() {
            page.offline
                .remember_online(token, &new_password, None)
                .await
                .map_err(|error| laravel::Error::new(503, error))?;
        }
    }
    Ok((success, page.simulated))
}

fn change_confirmed(html: &str) -> bool {
    let document = Html::parse_document(html);
    let text = document
        .root_element()
        .text()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    ![
        "password lama salah",
        "password lama tidak",
        "konfirmasi",
        "tidak sesuai",
        "gagal",
        "error",
        "salah",
        "failed",
    ]
    .iter()
    .any(|indicator| text.contains(indicator))
        && ["berhasil", "sukses", "success", "disimpan", "tersimpan"]
            .iter()
            .any(|indicator| text.contains(indicator))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    fn archive_app() -> laravel::Application {
        crate::testing::configure()
            .with_envs([
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", "sqlite::memory:"),
                ("PORTAL_ARCHIVE_ENABLED", "true"),
                ("PORTAL_ARCHIVE_OFFLINE_LOGIN", "true"),
            ])
            .refresh_database()
            .create()
    }

    #[cfg(feature = "sqlite")]
    #[laravel::test(app = archive_app)]
    async fn confirmed_password_change_replaces_the_offline_verifier(_app: laravel::Application) {
        use laravel::config::Env;
        use wiremock::matchers::{body_string_contains, method, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::snapshots::OfflineLogin;

        let server = MockServer::start().await;
        let env: Env = [("CAMPUS_BASE_URL", server.uri())].into_iter().collect();
        let client = PortalClient::for_mock_server(PortalConfig::from_env(&env));
        for (verb, key, value, html) in [
            (
                "GET",
                "mod",
                "",
                r#"<form method="post" action="?mod=loginact"><input name="txt_username"><input type="password" name="txt_password"></form>"#,
            ),
            ("POST", "mod", "loginact", "Dashboard Mahasiswa"),
            (
                "GET",
                "act",
                "dashboard",
                r#"<h1 class="student-name">Example Student</h1><a href="?mod=logout">Log out</a>"#,
            ),
            (
                "GET",
                "act",
                "password",
                r#"<form method="post" action="?mod=student&amp;act=passwordact"><input name="passwordold"><input name="password"><input name="konfirm"></form>"#,
            ),
        ] {
            let mock = Mock::given(method(verb));
            let mock = if value.is_empty() {
                mock.and(wiremock::matchers::query_param_is_missing(key))
            } else {
                mock.and(query_param(key, value))
            };
            mock.respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "sid=fixture; Path=/portal/")
                    .set_body_string(html),
            )
            .mount(&server)
            .await;
        }
        Mock::given(method("POST"))
            .and(query_param("act", "passwordact"))
            .and(body_string_contains("password=new-fixture-password"))
            .respond_with(ResponseTemplate::new(200).set_body_string("Password berhasil diubah."))
            .expect(1)
            .mount(&server)
            .await;

        let manager = PortalSessionManager::new(client.clone());
        let (token, _) = manager
            .create_session("202301001", "old-fixture-password", true)
            .await
            .unwrap();
        let page = load_with_client(&token, client).await.unwrap();
        let offline = page.offline.clone();
        offline
            .remember_online(&token, "old-fixture-password", None)
            .await
            .unwrap();
        assert_eq!(
            submit_page(
                &token,
                page,
                PortalPasswordChangeRequest {
                    current_password: "old-fixture-password".into(),
                    new_password: "new-fixture-password".into(),
                    new_password_confirmation: "new-fixture-password".into()
                }
            )
            .await
            .unwrap(),
            (true, false),
        );
        assert!(matches!(
            offline
                .login("202301001", "old-fixture-password")
                .await
                .unwrap(),
            OfflineLogin::WrongPassword
        ));
        assert!(matches!(
            offline
                .login("202301001", "new-fixture-password")
                .await
                .unwrap(),
            OfflineLogin::Authenticated { .. }
        ));
    }

    #[test]
    fn password_fields_follow_an_empty_form_between_table_rows() {
        let document = Html::parse_document(
            r#"<table>
            <tr><td><input name="before"></td></tr>
            <form method="post" action="?mod=student&amp;act=passwordact">
            <input type="hidden" name="csrf" value="campus-token">
            <tr><td><input type="password" name="data[passwordold]"></td></tr>
            <tr><td><input type="password" name="data[password]"></td></tr>
            <tr><td><input type="password" name="data[konfirm]"></td></tr>
            </form>
            <tr><td><form><input name="unrelated"></form></td></tr>
            </table><input name="outside">"#,
        );
        let form = document
            .select(&Selector::parse("form").unwrap())
            .next()
            .unwrap();
        assert!(form.child_elements().next().is_none());
        let fields = form_fields(form);
        assert_eq!(
            fields.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "csrf",
                "data[konfirm]",
                "data[password]",
                "data[passwordold]"
            ]
        );
        assert_eq!(fields["csrf"].value, "campus-token");
    }
}
