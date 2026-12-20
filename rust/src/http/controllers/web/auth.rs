use std::sync::Arc;

use laravel::Result;
use laravel::http::{IntoMiddleware, Json, Request, Response, header};
use laravel::session::Session;
use laravel::view::{View, view};
use serde_json::{Value, json};

use super::{Campus, forget_campus, protected_view_context, session_manager, token};
use crate::http::middleware::{
    EnsurePortalOnline, PortalSessionMiddleware, PortalSessionStatus, error_envelope,
};
use crate::http::rate_limit::mark_failed_login;
use crate::http::requests::{FormRequest, PortalLoginRequest, RequestContext};
use crate::portal::PortalError;

pub(super) const MISSING: &str = "Sesi kampus tidak ditemukan. Silakan masuk lagi.";
pub(super) const ENDED: &str = "Sesi kampus sudah berakhir. Silakan masuk lagi.";
const CHECK_FAILED: &str = "Sesi kampus belum bisa diperiksa. Coba lagi sebentar.";
const LOGIN_FAILED: &str = "Login gagal. Periksa kembali username dan password Anda.";
const UNREACHABLE: &str = "Portal kampus sedang tidak dapat diakses. Coba lagi beberapa saat.";

pub(crate) async fn password(session: Session) -> View {
    view("auth.password", protected_view_context(&session))
}

pub(crate) async fn login(session: Session, mut request: Request) -> Result<Response> {
    request.load_input().await?;
    let form = match PortalLoginRequest::validate_json(request.parse()?, &RequestContext::default())
    {
        Ok(form) => form,
        Err(error) => return Ok(Response::new(Json(error.api_body())).with_status(error.status())),
    };
    let manager = session_manager()?;
    let (new_token, campus) = match manager
        .create_session(
            &form.username,
            &form.password,
            form.background_sync == Some(true),
        )
        .await
    {
        Ok(campus) => campus,
        Err(PortalError::CredentialsRefused | PortalError::LoginUnconfirmed) => {
            mark_failed_login(&request);
            return Ok(failure(401, LOGIN_FAILED, false));
        }
        Err(PortalError::Connection | PortalError::InvalidResponse) => {
            return Ok(failure(503, UNREACHABLE, false));
        }
        Err(_) => return Ok(failure(503, CHECK_FAILED, false)),
    };

    let previous = token(&session);
    session.regenerate()?;
    if let Some(previous) = previous {
        let _ = manager.destroy_session_locally(&previous).await;
    }
    session.put("campus_session_token", new_token);
    session.put("campus_user_info", &campus.user_info);
    session.put("campus_offline", false);
    session.forget("campus_offline_reconnect");
    let mut data = session_data(&campus);
    data["expires_at"] = json!(campus.expires_at);
    Ok(success("Login berhasil", true, Some(data)))
}

pub(crate) async fn check(session: Session, request: Request) -> Response {
    let Some(token) = token(&session) else {
        return failure(401, MISSING, false);
    };
    let valid = if request.header(PortalSessionMiddleware::<Campus>::BACKGROUND_HEADER) == Some("1")
    {
        Campus.is_session_usable(&token).await
    } else {
        Campus.validate_session(&token).await
    };
    match valid {
        Ok(true) => {
            if let Ok(manager) = session_manager() {
                return match manager.get_session(&token).await {
                    Ok(Some(campus)) => {
                        success("Session is valid", true, Some(session_data(&campus)))
                    }
                    Ok(None) => expired(),
                    Err(_) => check_failed(),
                };
            }
            check_failed()
        }
        Ok(false) => expired(),
        Err(_) => check_failed(),
    }
}

pub(crate) async fn refresh(session: Session) -> Response {
    let Some(token) = token(&session) else {
        return failure(401, MISSING, false);
    };
    let Ok(manager) = session_manager() else {
        return check_failed();
    };
    match manager.get_session(&token).await {
        Ok(Some(campus)) if campus.is_offline => {
            return failure(
                409,
                "Kamu sedang di mode offline. Keluar lalu masuk lagi saat portal kampus sudah bisa diakses.",
                true,
            );
        }
        Ok(_) => {}
        Err(_) => return check_failed(),
    }
    match manager.refresh_session(&token).await {
        Ok(_) => match manager.get_session(&token).await {
            Ok(Some(campus)) => success(
                "Session refreshed successfully",
                true,
                Some(json!({ "expires_at": campus.expires_at })),
            ),
            Ok(None) => expired(),
            Err(_) => check_failed(),
        },
        Err(PortalError::Connection) => failure(503, UNREACHABLE, true),
        Err(PortalError::SessionExpired) => {
            forget_campus(&session);
            failure(401, "Sesi gagal diperbarui. Silakan masuk lagi.", false)
        }
        Err(_) => check_failed(),
    }
}

pub(crate) async fn logout(session: Session) -> Result<Response> {
    let cleared = if let Some(token) = token(&session) {
        match session_manager() {
            Ok(manager) => manager.destroy_session(&token).await.is_ok(),
            Err(_) => false,
        }
    } else {
        true
    };
    session.invalidate()?;
    let message = if cleared {
        "Logout berhasil"
    } else {
        "Logout berhasil (session cleared)"
    };
    Ok(success(message, false, None))
}

fn session_data(campus: &crate::portal::PortalSession) -> Value {
    json!({
        "user_info": campus.user_info,
        "offline": campus.is_offline,
        "offline_reconnect": campus.is_offline.then_some("manual"),
        "background_sync": null,
    })
}

pub(super) fn success(message: &str, valid: bool, data: Option<Value>) -> Response {
    let mut body = error_envelope(message, valid);
    body["status"] = json!("success");
    if let Some(data) = data {
        body["data"] = data;
    }
    Response::new(Json(body))
}

pub(super) fn failure(status: u16, message: &str, valid: bool) -> Response {
    Response::new(Json(error_envelope(message, valid))).with_status(status)
}

fn expired() -> Response {
    let mut body = error_envelope(ENDED, false);
    body["data"] = Value::Null;
    Response::new(Json(body)).with_status(401)
}

fn check_failed() -> Response {
    failure(503, CHECK_FAILED, true).with_header(header::RETRY_AFTER, "5")
}

pub(crate) fn online_session() -> impl IntoMiddleware {
    let campus = Arc::new(Campus);
    (
        PortalSessionMiddleware::new(campus.clone()),
        EnsurePortalOnline::new(campus),
    )
}
