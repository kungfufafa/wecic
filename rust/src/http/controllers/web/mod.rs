pub(crate) mod auth;
pub(crate) mod guest;
pub(crate) mod legal;
pub(crate) mod notebook;
pub(crate) mod password;

mod notebook_ai;

use std::sync::Arc;

use jiff::Timestamp;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::session::Session;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::portal::PortalConfig;
use crate::http::middleware::{EnsurePortalWebSession, PortalSessionStatus};
use crate::portal::{PortalClient, PortalError, PortalSessionManager};

struct Campus;

fn portal_client() -> Result<PortalClient, PortalError> {
    PortalClient::new(laravel::config().section::<PortalConfig>().clone())
}

fn session_manager() -> Result<PortalSessionManager, PortalError> {
    portal_client().map(PortalSessionManager::new)
}

fn token(session: &Session) -> Option<String> {
    session
        .get::<String>("campus_session_token")
        .filter(|token| !token.is_empty() && token != "0")
}

fn forget_campus(session: &Session) {
    for key in [
        "campus_session_token",
        "campus_user_info",
        "campus_offline",
        "campus_offline_reconnect",
    ] {
        session.forget(key);
    }
}

impl PortalSessionStatus for Campus {
    async fn validate_session(&self, token: &str) -> laravel::Result<bool> {
        if token == "0" {
            return Ok(false);
        }
        Ok(session_manager()?.validate_session(token).await?)
    }

    async fn is_session_usable(&self, token: &str) -> laravel::Result<bool> {
        Ok(session_manager()?
            .get_session(token)
            .await?
            .is_some_and(|campus| campus.is_active && campus.expires_at > Timestamp::now()))
    }

    async fn is_offline_session(&self, token: Option<&str>) -> laravel::Result<bool> {
        let Some(token) = token else { return Ok(false) };
        Ok(session_manager()?
            .get_session(token)
            .await?
            .is_some_and(|campus| campus.is_offline))
    }

    async fn offline_reconnect_mode(&self, _: &str) -> laravel::Result<Option<String>> {
        Ok(Some("manual".into()))
    }
}

pub(crate) struct RequirePortalSession;

impl Middleware for RequirePortalSession {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        EnsurePortalWebSession::new(Arc::new(Campus))
            .handle(request, next)
            .await
    }
}

fn view_context() -> Value {
    let config = laravel::config();
    json!({
        "app_name": config.app.name,
        "campus_base": config.section::<PortalConfig>().base_url,
    })
}

fn protected_view_context(session: &Session) -> Value {
    let config = laravel::config();
    let mut context = view_context();
    context["session_id"] = json!(session.id());
    context["refreshable_datasets"] = json!(
        config
            .section::<PortalConfig>()
            .datasets
            .iter()
            .filter_map(|(name, data)| (!data.parameterized).then_some(name))
            .collect::<Vec<_>>()
    );
    if let Some(token) = token(session) {
        let mut fingerprint = Sha256::new();
        fingerprint.update(b"device-cache|");
        fingerprint.update(token.as_bytes());
        context["cache_owner"] = json!(hex::encode(&fingerprint.finalize()[..16]));
    }
    context
}
