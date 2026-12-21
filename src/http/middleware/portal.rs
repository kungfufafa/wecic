use std::sync::Arc;

use laravel::Result;
use laravel::http::{Json, Middleware, Next, Redirect, Request, Response, header};
use serde_json::{Value, json};

use super::PortalSession;
use crate::http::errors::{PageNavigation, asks_for_json, navigation_error_page};

const SESSION_MISSING: &str = "Sesi kampus tidak ditemukan. Silakan masuk lagi.";
const SESSION_ENDED: &str = "Sesi kampus sudah berakhir. Silakan masuk lagi.";
const CHECK_FAILED: &str = "Sesi kampus belum bisa diperiksa. Coba lagi sebentar.";

pub trait PortalSessionStatus: Send + Sync + 'static {
    fn validate_session(&self, token: &str) -> impl Future<Output = Result<bool>> + Send;
    fn is_session_usable(&self, token: &str) -> impl Future<Output = Result<bool>> + Send;
    fn is_offline_session(&self, token: Option<&str>) -> impl Future<Output = Result<bool>> + Send;
    fn offline_reconnect_mode(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Option<String>>> + Send;
}

pub struct PortalSessionMiddleware<S> {
    status: Arc<S>,
    page: bool,
}

impl<S> PortalSessionMiddleware<S> {
    pub const BACKGROUND_HEADER: &str = "x-mycic-background";

    pub fn new(status: Arc<S>) -> Self {
        Self {
            status,
            page: false,
        }
    }

    #[must_use]
    pub fn page_mode(mut self) -> Self {
        self.page = true;
        self
    }
}

fn campus_token(session: Option<&PortalSession>) -> Option<String> {
    session?.get("campus_session_token")
}

fn forget_campus_session(session: Option<&PortalSession>) {
    if let Some(session) = session {
        session.forget("campus_session_token");
        session.forget("campus_user_info");
    }
}

fn login_redirect() -> Response {
    Response::new(Redirect::to("/login")).with_status(302)
}

pub(crate) fn error_envelope(message: &str, session_valid: bool) -> Value {
    let timestamp = laravel::now()
        .timestamp()
        .strftime("%Y-%m-%dT%H:%M:%S%.6fZ")
        .to_string();
    json!({
        "status": "error",
        "message": message,
        "meta": { "timestamp": timestamp, "campus_session_valid": session_valid },
    })
}

fn session_error(message: &str, page: bool) -> Response {
    if page {
        login_redirect()
    } else {
        Response::new(Json(error_envelope(message, false))).with_status(401)
    }
}

fn check_failed(page: bool) -> Response {
    if page {
        navigation_error_page("Layanan tidak tersedia", CHECK_FAILED, 503)
    } else {
        Response::new(Json(error_envelope(CHECK_FAILED, true)))
            .with_status(503)
            .with_header(header::RETRY_AFTER, "5")
    }
}

impl<S: PortalSessionStatus> Middleware for PortalSessionMiddleware<S> {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let page = self.page && !asks_for_json(&request);
        if page {
            request.extensions_mut().insert(PageNavigation);
        }
        let session = PortalSession::of(&request);
        let Some(token) =
            campus_token(session.as_ref()).filter(|token| !token.is_empty() && token != "0")
        else {
            return Ok(session_error(SESSION_MISSING, page));
        };

        let valid = if request.header(Self::BACKGROUND_HEADER) == Some("1") {
            self.status.is_session_usable(&token).await
        } else {
            self.status.validate_session(&token).await
        };
        match valid {
            Ok(true) => {
                let mut response = next.run(request).await;
                if page {
                    response.extensions_mut().insert(PageNavigation);
                }
                Ok(response)
            }
            Ok(false) => {
                forget_campus_session(session.as_ref());
                Ok(session_error(SESSION_ENDED, page))
            }
            Err(_) => Ok(check_failed(page)),
        }
    }
}

pub struct EnsurePortalWebSession<S>(Arc<S>);

impl<S> EnsurePortalWebSession<S> {
    pub fn new(status: Arc<S>) -> Self {
        Self(status)
    }
}

impl<S: PortalSessionStatus> Middleware for EnsurePortalWebSession<S> {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let session = PortalSession::of(&request);
        let Some((session, token)) = session.as_ref().and_then(|session| {
            campus_token(Some(session))
                .filter(|token| !token.is_empty())
                .map(|token| (session, token))
        }) else {
            forget_campus_session(session.as_ref());
            return Ok(login_redirect());
        };
        match self.0.validate_session(&token).await {
            Ok(true) => {}
            Ok(false) => {
                forget_campus_session(Some(session));
                return Ok(login_redirect());
            }
            Err(_) => return Ok(check_failed(true)),
        }

        let offline = match self.0.is_offline_session(Some(&token)).await {
            Ok(offline) => offline,
            Err(_) => return Ok(check_failed(true)),
        };
        session.put("campus_offline", offline)?;
        let reconnect = if offline {
            match self.0.offline_reconnect_mode(&token).await {
                Ok(reconnect) => reconnect,
                Err(_) => return Ok(check_failed(true)),
            }
        } else {
            None
        };
        session.put("campus_offline_reconnect", reconnect)?;
        Ok(next.run(request).await)
    }
}

pub struct EnsurePortalOnline<S> {
    status: Arc<S>,
    page: bool,
}

impl<S> EnsurePortalOnline<S> {
    pub const OFFLINE_MESSAGE: &str = "Kamu sedang di mode offline, jadi aksi ke portal kampus belum bisa dijalankan. WeCIC menyambung lagi otomatis begitu portal bisa diakses.";

    pub fn new(status: Arc<S>) -> Self {
        Self {
            status,
            page: false,
        }
    }

    #[must_use]
    pub fn page_mode(mut self) -> Self {
        self.page = true;
        self
    }

    pub fn offline_response() -> Response {
        let mut data = error_envelope(Self::OFFLINE_MESSAGE, true);
        data["meta"]["offline"] = true.into();
        Response::new(Json(data)).with_status(503)
    }
}

impl<S: PortalSessionStatus> Middleware for EnsurePortalOnline<S> {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let token = campus_token(PortalSession::of(&request).as_ref());
        if !self.status.is_offline_session(token.as_deref()).await? {
            return Ok(next.run(request).await);
        }
        if self.page && !asks_for_json(&request) {
            return Ok(navigation_error_page(
                "Belum tersedia di mode offline",
                Self::OFFLINE_MESSAGE,
                503,
            ));
        }
        Ok(Self::offline_response())
    }
}
