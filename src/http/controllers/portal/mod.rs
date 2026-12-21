use laravel::http::{Json, Request, Response};
use serde_json::{Value, json};

use crate::http::middleware::{PortalSession, error_envelope};

pub(crate) mod account;
pub(crate) mod auth;
pub(crate) mod notifications;
pub(crate) mod password;

pub(crate) const NO_SESSION: &str = "Sesi kampus tidak ditemukan. Silakan masuk lagi.";
pub(crate) const ENDED_SESSION: &str = "Sesi kampus sudah berakhir. Silakan masuk lagi.";

pub(crate) fn token(request: &Request) -> Option<(PortalSession, String)> {
    let session = PortalSession::of(request)?;
    let token: String = session.get("campus_session_token")?;
    (!token.is_empty() && token != "0").then_some((session, token))
}

pub(crate) fn failure(message: &str, code: u16, valid: bool) -> Response {
    Response::new(Json(error_envelope(message, valid))).with_status(code)
}

pub(crate) fn success(message: &str, data: Option<Value>, valid: bool) -> Response {
    let mut body = error_envelope(message, valid);
    body["status"] = json!("success");
    if let Some(data) = data {
        body["data"] = data;
    }
    Response::new(Json(body))
}
