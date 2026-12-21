use std::sync::Arc;

use laravel::Result;
use laravel::config::broadcasting::ConnectionConfig;
use laravel::db::{self, col, values};
use laravel::http::{Json, Middleware, Next, Request, Response};
use laravel::time::{Dates, ToSpan};
use serde_json::{Map, Value, json};

use super::{ENDED_SESSION, NO_SESSION, failure, success, token};
use crate::auth::sanctum::{MobileSession, hash_sanctum_token};
use crate::config::portal::PortalConfig;
use crate::config::services::SanctumConfig;
use crate::http::handlers::portal_data::login::{background_status, update_offline_background};
use crate::http::middleware::{
    PortalSession, PortalSessionStatus, StartPortalSession, error_envelope,
};
use crate::http::rate_limit::mark_failed_login;
use crate::jobs::{FlushPortalOutboxJob, RefreshPortalSessionJob};
use crate::portal::{
    PortalError, PortalSession as CampusSession, PortalSessionManager, is_reviewer_username,
};
use crate::snapshots::{OfflineAccess, OfflineLogin};

const CHECK_FAILED: &str = "Sesi kampus belum bisa diperiksa. Coba lagi sebentar.";
const PORTAL_UNREACHABLE: &str =
    "Portal kampus sedang tidak dapat diakses. Coba lagi beberapa saat.";
const TOKENABLE: &str = r"App\Models\PortalMobileSession";

pub(crate) struct Auth {
    pub(crate) sessions: PortalSessionManager,
}

impl Auth {
    pub(crate) fn new(sessions: PortalSessionManager) -> Self {
        Self { sessions }
    }

    pub(crate) fn of(request: &Request) -> Result<Arc<Self>> {
        request
            .extension::<Arc<Self>>()
            .cloned()
            .ok_or_else(|| laravel::abort(500))
    }

    fn offline(&self) -> OfflineAccess {
        let config = laravel::config();
        OfflineAccess::new(
            config.section::<PortalConfig>().clone(),
            self.sessions.clone(),
            config.app.key.as_deref(),
        )
    }

    pub(super) async fn offline_owner(&self, token: &str) -> Result<Option<String>> {
        self.offline()
            .offline_session_owner(token)
            .await
            .map_err(|error| laravel::Error::new(503, error))
    }
}

pub(crate) struct InjectAuth(pub Arc<Auth>);

impl Middleware for InjectAuth {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        request.extensions_mut().insert(Arc::clone(&self.0));
        Ok(next.run(request).await)
    }
}

pub(crate) struct AuthorizeChannelSession;

impl Middleware for AuthorizeChannelSession {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let auth = Auth::of(&request)?;
        if let Some((_, token)) = token(&request)
            && auth.is_session_usable(&token).await?
        {
            return Ok(next.run(request).await);
        }
        Err(laravel::abort(403))
    }
}

impl PortalSessionStatus for Auth {
    async fn validate_session(&self, token: &str) -> Result<bool> {
        Ok(self.offline_owner(token).await?.is_some()
            || self.sessions.validate_session(token).await?)
    }

    async fn is_session_usable(&self, token: &str) -> Result<bool> {
        Ok(self.offline_owner(token).await?.is_some()
            || self.sessions.get_session(token).await?.is_some_and(usable))
    }

    async fn is_offline_session(&self, token: Option<&str>) -> Result<bool> {
        let Some(token) = token else { return Ok(false) };
        Ok(self.offline_owner(token).await?.is_some()
            || self
                .sessions
                .get_session(token)
                .await?
                .is_some_and(|session| session.is_offline))
    }

    async fn offline_reconnect_mode(&self, token: &str) -> Result<Option<String>> {
        Ok(self.offline_owner(token).await?.map(|_| "manual".into()))
    }
}

fn usable(session: CampusSession) -> bool {
    session.is_active && session.expires_at > laravel::time::Timestamp::now()
}

pub(crate) async fn input(request: &mut Request) -> Result<Map<String, Value>> {
    request.load_input().await?;
    request.parse()
}

pub(crate) fn invalid(errors: Map<String, Value>, first: &str) -> Response {
    Response::new(Json(
        json!({ "status": "error", "message": first, "errors": errors }),
    ))
    .with_status(422)
}

fn login_errors(fields: &Map<String, Value>, mobile: bool) -> Option<Response> {
    let mut errors = Map::new();
    let mut first = None;
    let mut error = |key: &str, message: String| {
        first.get_or_insert_with(|| message.clone());
        errors.insert(key.into(), json!([message]));
    };
    for key in ["username", "password"] {
        match fields.get(key) {
            None | Some(Value::Null) => error(key, "Username dan password harus diisi".into()),
            Some(Value::String(value)) if value.trim().is_empty() => {
                error(key, "Username dan password harus diisi".into());
            }
            Some(Value::String(value)) if value.chars().count() > 255 => {
                error(
                    key,
                    format!("The {key} field must not be greater than 255 characters."),
                );
            }
            Some(Value::String(_)) => {}
            _ => error(key, format!("The {key} field must be a string.")),
        }
    }
    if fields.get("background_sync").is_some_and(|value| {
        !value.is_boolean()
            && !matches!(value.as_i64(), Some(0 | 1))
            && !matches!(value.as_str(), Some("0" | "1"))
    }) {
        error(
            "background_sync",
            "Pilihan sinkronisasi background tidak valid.".into(),
        );
    }
    if mobile {
        match fields.get("device_name") {
            None | Some(Value::Null) => {}
            Some(Value::String(name)) if name.chars().count() > 100 => {
                error(
                    "device_name",
                    "Nama perangkat maksimal 100 karakter.".into(),
                );
            }
            Some(Value::String(_)) => {}
            _ => error("device_name", "Nama perangkat tidak valid.".into()),
        }
    }
    first.map(|message| invalid(errors, &message))
}

fn realtime() -> Option<Value> {
    let config = laravel::config();
    let broadcasting = &config.broadcasting;
    let ConnectionConfig::Reverb(reverb) = broadcasting.connections.get(&broadcasting.default)?
    else {
        return None;
    };
    if reverb.key.trim().is_empty() {
        return None;
    }
    let public_url = config
        .section::<PortalConfig>()
        .realtime
        .public_url
        .as_deref()
        .filter(|url| !url.trim().is_empty());
    let endpoint = url::Url::parse(public_url.unwrap_or(&reverb.endpoint)).ok()?;
    Some(json!({
        "key": reverb.key,
        "host": endpoint.host_str()?,
        "port": endpoint.port_or_known_default()?,
        "scheme": endpoint.scheme(),
    }))
}

fn mobile_data(data: &mut Value, session: &PortalSession) {
    data["channel"] = json!(format!("portal.session.{}", session.id()));
    data["realtime"] = json!(realtime());
}

pub(crate) fn date(timestamp: laravel::time::Timestamp) -> String {
    timestamp.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

pub(crate) async fn login(mut request: Request) -> Result<Response> {
    let fields = input(&mut request).await?;
    let mobile = StartPortalSession::is_token_request(&request);
    if let Some(response) = login_errors(&fields, mobile) {
        return Ok(response);
    }
    let username = fields["username"].as_str().unwrap_or_default().trim();
    let password = fields["password"].as_str().unwrap_or_default();
    let opt_in = fields.get("background_sync").map(|value| {
        value.as_bool() == Some(true) || value.as_i64() == Some(1) || value.as_str() == Some("1")
    });
    let auth = Auth::of(&request)?;
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let reviewer = is_reviewer_username(&portal.reviewer, username);
    let offline = auth.offline();
    let owner = offline.owner_for_username(username);
    let previous_hash = if !reviewer && offline.enabled() && portal.outbox.enabled {
        offline
            .find(&owner)
            .await
            .ok()
            .flatten()
            .map(|account| account.password_hash)
            .filter(|hash| !hash.is_empty())
    } else {
        None
    };
    let session = PortalSession::of(&request).ok_or_else(|| laravel::abort(500))?;
    let (campus_token, user_info, expires_at, is_offline) = match auth
        .sessions
        .create_session(username, password, opt_in != Some(false))
        .await
    {
        Ok((token, campus)) => {
            let remembered = async {
                if reviewer {
                    return Ok(());
                }
                if opt_in == Some(false) {
                    offline.disable_background_sync(username).await?;
                }
                if offline.enabled() || (opt_in != Some(false) && offline.background_configured()) {
                    offline
                        .remember_online(&token, password, opt_in)
                        .await
                        .map_err(|error| laravel::Error::new(503, error))?;
                }
                Ok::<_, laravel::Error>(())
            }
            .await;
            if let Err(error) = remembered {
                let _ = auth.sessions.destroy_session(&token).await;
                return Err(error);
            }
            (token, json!(campus.user_info), campus.expires_at, false)
        }
        Err(PortalError::Connection | PortalError::InvalidResponse) => {
            match offline.login(username, password).await {
                Ok(OfflineLogin::Authenticated {
                    session_token,
                    user_info,
                }) => {
                    if let Err(error) =
                        update_offline_background(&offline, &owner, username, password, opt_in)
                            .await
                    {
                        let _ = offline.end_offline_session(&session_token).await;
                        return Err(error);
                    }
                    let seconds =
                        i64::try_from(portal.session_idle_timeout.max(1)).unwrap_or(i64::MAX);
                    (
                        session_token,
                        user_info,
                        laravel::now().plus(seconds.seconds()).timestamp(),
                        true,
                    )
                }
                Ok(OfflineLogin::WrongPassword) => {
                    mark_failed_login(&request);
                    return Ok(failure(PORTAL_UNREACHABLE, 503, false));
                }
                _ => return Ok(failure(PORTAL_UNREACHABLE, 503, false)),
            }
        }
        Err(PortalError::CredentialsRefused | PortalError::LoginUnconfirmed) => {
            mark_failed_login(&request);
            return Ok(failure(
                "Login gagal. Periksa kembali username dan password Anda.",
                401,
                false,
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(previous) = session.get::<String>("campus_session_token") {
        let _ = offline.end_offline_session(&previous).await;
        let _ = auth.sessions.destroy_session_locally(&previous).await;
    }
    session.regenerate()?;
    session.put("campus_session_token", &campus_token)?;
    session.put("campus_user_info", &user_info)?;
    session.put("campus_offline", is_offline)?;
    let reconnect = is_offline.then_some("manual");
    session.put("campus_offline_reconnect", reconnect)?;
    session.forget("portal_outbox_credential");
    if is_offline && let Some(hash) = previous_hash {
        session.put("portal_outbox_credential", hash)?;
    }
    if let Err(error) = super::account::track(
        &owner,
        &campus_token,
        &session.id(),
        portal.session_idle_timeout,
    )
    .await
    {
        laravel::report(error);
    }
    let mut data = json!({
        "user_info": user_info,
        "expires_at": date(expires_at),
        "offline": is_offline,
        "offline_reconnect": reconnect,
        "background_sync": if reviewer { Value::Null } else { background_status(portal, &offline, &owner).await },
    });
    if mobile {
        let device_name = fields
            .get("device_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let previous = StartPortalSession::mobile_session(&request);
        let (bearer, binding) = issue(session.id(), device_name, previous).await?;
        StartPortalSession::bind_mobile_session(&request, Some(binding));
        data["token"] = json!(bearer);
        data["token_type"] = json!("Bearer");
        mobile_data(&mut data, &session);
    }
    if !is_offline && !reviewer {
        if let Err(error) = RefreshPortalSessionJob::schedule(&campus_token, &auth.sessions).await {
            laravel::report(error);
        }
        if !portal.demo
            && let Err(error) = FlushPortalOutboxJob::dispatch_after_login(
                &campus_token,
                &owner,
                password,
                session.id(),
            )
            .await
        {
            laravel::report(error);
        }
    }
    let message = if is_offline {
        "Portal kampus sedang tidak bisa diakses. Kamu masuk dalam mode offline: data diambil dari arsip WeCIC dan aksi ke portal belum tersedia. Keluar lalu masuk lagi saat portal kampus sudah bisa diakses."
    } else {
        "Login berhasil"
    };
    Ok(success(message, Some(data), true))
}

async fn issue(
    session_id: String,
    device_name: Option<&str>,
    previous: Option<MobileSession>,
) -> Result<(String, MobileSession)> {
    let prefix = laravel::config()
        .section::<SanctumConfig>()
        .token_prefix
        .clone();
    let plain = format!("{prefix}{}", laravel::str::random(64));
    let token_hash = hash_sanctum_token(&plain);
    let now = laravel::now().timestamp();
    let (id, token_id) = db::transaction(async |_| {
        let id = db::table("portal_mobile_sessions")
            .insert_get_id(
                values! {
                    "session_id": session_id.as_str(),
                    "device_name": device_name,
                    "created_at": now,
                    "updated_at": now
                },
                "id",
            )
            .await?;
        let token_id = db::table("personal_access_tokens")
            .insert_get_id(
                values! {
                    "tokenable_type": TOKENABLE,
                    "tokenable_id": id,
                    "name": "mobile",
                    "token": token_hash.as_str(),
                    "abilities": "[\"*\"]",
                    "last_used_at": now,
                    "created_at": now,
                    "updated_at": now
                },
                "id",
            )
            .await?;
        if let Some(previous) = previous {
            db::table("portal_push_tokens")
                .filter(col("portal_mobile_session_id").eq(previous.id))
                .update(values! { "portal_mobile_session_id": id, "updated_at": now })
                .await?;
            revoke(previous.id).await?;
        }
        Ok((id, token_id))
    })
    .await?;
    Ok((
        format!("{token_id}|{plain}"),
        MobileSession { id, session_id },
    ))
}

pub(super) async fn revoke(id: i64) -> Result<()> {
    db::table("personal_access_tokens")
        .filter(col("tokenable_type").eq(TOKENABLE))
        .filter(col("tokenable_id").eq(id))
        .delete()
        .await?;
    db::table("portal_mobile_sessions")
        .filter(col("id").eq(id))
        .delete()
        .await?;
    Ok(())
}

pub(crate) async fn check(request: Request) -> Result<Response> {
    let Some((session, token)) = token(&request) else {
        return Ok(failure(NO_SESSION, 401, false));
    };
    let auth = Auth::of(&request)?;
    let valid = if request.header("x-mycic-background") == Some("1") {
        auth.is_session_usable(&token).await
    } else {
        auth.validate_session(&token).await
    };
    match valid {
        Ok(true) => {
            let mut data = json!({
                "user_info": session.get::<Value>("campus_user_info"),
                "offline": auth.is_offline_session(Some(&token)).await?,
                "offline_reconnect": session.get::<Value>("campus_offline_reconnect"),
                "background_sync": null,
            });
            if StartPortalSession::is_token_request(&request) {
                mobile_data(&mut data, &session);
            }
            Ok(success("Session is valid", Some(data), true))
        }
        Ok(false) => {
            let mut body = error_envelope(ENDED_SESSION, false);
            body["data"] = Value::Null;
            Ok(Response::new(Json(body)).with_status(401))
        }
        Err(_) => Ok(check_failed()),
    }
}

fn check_failed() -> Response {
    failure(CHECK_FAILED, 503, true).with_header("retry-after", "5")
}

pub(crate) async fn refresh(request: Request) -> Result<Response> {
    let Some((session, token)) = token(&request) else {
        return Ok(failure(NO_SESSION, 401, false));
    };
    let auth = Auth::of(&request)?;
    if auth.offline_owner(&token).await?.is_some() {
        return Ok(failure(
            "Kamu sedang di mode offline. Keluar lalu masuk lagi saat portal kampus sudah bisa diakses.",
            409,
            true,
        ));
    }
    match auth.is_offline_session(Some(&token)).await {
        Ok(true) => {
            return Ok(failure(
                "Kamu sedang di mode offline. WeCIC menyambung lagi otomatis begitu portal kampus bisa diakses.",
                409,
                true,
            ));
        }
        Ok(false) => {}
        Err(_) => return Ok(check_failed()),
    }
    let response = match auth.sessions.refresh_session(&token).await {
        Ok(_) => match auth.sessions.get_session(&token).await {
            Ok(stored) => success(
                "Session refreshed successfully",
                Some(json!({
                    "expires_at": stored.map(|session| date(session.expires_at)),
                })),
                true,
            ),
            Err(_) => check_failed(),
        },
        Err(PortalError::Connection) => failure(PORTAL_UNREACHABLE, 503, true),
        Err(PortalError::SessionExpired) => {
            session.forget("campus_session_token");
            session.forget("campus_user_info");
            failure("Sesi gagal diperbarui. Silakan masuk lagi.", 401, false)
        }
        Err(_) => check_failed(),
    };
    Ok(response)
}

pub(crate) async fn logout(mut request: Request) -> Result<Response> {
    let fields = input(&mut request).await?;
    let auth = Auth::of(&request)?;
    if let Some(binding) = StartPortalSession::mobile_session(&request) {
        let revoked = db::transaction(async move |_| {
            db::table("portal_push_tokens")
                .filter(col("portal_mobile_session_id").eq(binding.id))
                .delete()
                .await?;
            revoke(binding.id).await
        })
        .await;
        if revoked.is_ok() {
            StartPortalSession::bind_mobile_session(&request, None);
        }
    }
    let mut cleared = true;
    if let Some((_, token)) = token(&request) {
        if let Some(push) = fields
            .get("push_token")
            .and_then(Value::as_str)
            .filter(|push| !push.is_empty())
            && let Ok(Some(owner)) = super::notifications::owner(&auth, &token).await
        {
            let _ = db::table("portal_push_tokens")
                .filter(col("owner_hash").eq(owner))
                .filter(col("token").eq(push))
                .delete()
                .await;
        }
        cleared &= auth.offline().end_offline_session(&token).await.is_ok();
        cleared &= auth.sessions.destroy_session(&token).await.is_ok();
    }
    if let Some(cookie) = request.extension::<laravel::session::Session>() {
        cookie.invalidate()?;
        cookie.regenerate_token()?;
    } else if let Some(session) = PortalSession::of(&request) {
        session.flush();
    }
    let message = if cleared {
        "Logout berhasil"
    } else {
        "Logout berhasil (session cleared)"
    };
    Ok(success(message, None, false))
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::actions::{
        AttendanceTarget, CredentialBinding, OutboxAction, OutboxStatus, PortalOutbox,
    };
    use crate::models::{PortalOfflineAccount, PortalOutboxItem};
    use crate::portal::PortalClient;
    use laravel::config::Env;
    use laravel::model::create;
    use laravel::testing::prelude::*;
    use wiremock::matchers::{method, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn successful_login_with_background_sync_off_clears_stored_credentials() -> Result<()> {
        let server = MockServer::start().await;
        let base = server.uri();
        let portal = PortalConfig::from_env(&Env::from_iter([
            ("CAMPUS_BASE_URL", base.as_str()),
            ("CAMPUS_REQUEST_DELAY", "0"),
            ("PORTAL_OWNER_KEY", "fixture-owner-key"),
            ("CAMPUS_AUTO_RELOGIN", "true"),
        ]));
        let manager = PortalSessionManager::new(PortalClient::for_mock_server(portal.clone()));
        let offline = OfflineAccess::new(portal, manager.clone(), None);
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<form method="post" action="?mod=loginact"><input name="txt_username"><input name="txt_password" type="password"></form>"#,
            ))
            .mount(&server).await;
        Mock::given(method("POST"))
            .and(query_param("mod", "loginact"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("Dashboard Mahasiswa")
                    .insert_header("set-cookie", "sid=first; Path=/portal/"),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("act", "dashboard"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<title>Dashboard Mahasiswa</title><a href="?mod=logout">Log out</a>"#,
            ))
            .with_priority(1)
            .mount(&server)
            .await;
        let app = crate::testing::configure()
            .with_envs([
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", "sqlite::memory:"),
                ("PORTAL_OWNER_KEY", "fixture-owner-key"),
                ("PORTAL_ARCHIVE_OFFLINE_LOGIN", "false"),
            ])
            .refresh_database()
            .with_routing(|routing, _| {
                routing.api(move |route| {
                    route
                        .post("/test-opt-out", login)
                        .middleware(laravel::session::StartSession)
                        .middleware(InjectAuth(Arc::new(Auth::new(manager))));
                });
            })
            .create();
        app.scope(async || {
            let username = "202301001";
            let owner = offline.owner_for_username(username);
            let account = create!(PortalOfflineAccount {
                owner_hash: &owner,
                password_hash: "fixture-hash",
                credentials: Some(json!({"username": username, "password": "old-password"})),
                user_info: json!({}),
                background_sync_enabled_at: Some(laravel::now().timestamp()),
                last_online_login_at: laravel::now().timestamp(),
            }).await?;
            let matching = PortalOutboxItem::factory().for_owner(&owner)
                .queued_with_password("new-password").await?.create().await?;
            let refused = PortalOutboxItem::factory().for_owner(&owner)
                .queued_with_password("old-password").await?.create().await?;
            let _disk = laravel::storage::fake("local")?;
            let outbox = PortalOutbox::new(laravel::config().section::<PortalConfig>());
            let local = outbox.queue(
                &owner,
                OutboxAction::Attendance {
                    target: AttendanceTarget { course_id: 1, module_id: 2, meeting_number: None },
                    fields: Default::default(),
                },
                CredentialBinding::Bound(laravel::hash::make("new-password").await?.into_string()),
                None,
                None,
            ).await.unwrap();
            let queue = laravel::queue::fake();
            app.post("/api/test-opt-out")
                .json(json!({"username": username, "password": "new-password", "background_sync": false}))
                .await.assert_ok();
            let saved = PortalOfflineAccount::find(account.id).await?.unwrap();
            assert!(saved.credentials.is_none());
            assert!(saved.background_sync_enabled_at.is_none());
            assert_eq!(saved.password_hash, "fixture-hash");
            queue.assert_pushed_times::<FlushPortalOutboxJob>(1);
            let matching = PortalOutboxItem::find(matching.id).await?.unwrap();
            assert!(matching.confirmed_at.is_some());
            assert_eq!(matching.status, PortalOutboxItem::STATUS_QUEUED);
            let refused = PortalOutboxItem::find(refused.id).await?.unwrap();
            assert_eq!(refused.status, PortalOutboxItem::STATUS_FAILED);
            let entries = outbox.items(&owner).await.unwrap();
            let local = entries.iter().find(|entry| entry.id == local.id).unwrap();
            assert!(local.confirmed_at.is_some());
            assert_eq!(local.status, OutboxStatus::Queued);
            Ok(())
        }).await
    }
}
