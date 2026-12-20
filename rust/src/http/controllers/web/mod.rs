pub(crate) mod auth;
pub(crate) mod guest;
pub(crate) mod legal;
pub(crate) mod notebook;
pub(crate) mod password;

mod notebook_ai;

use laravel::session::Session;
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::http::middleware::PortalSessionStatus;
use crate::http::portal::auth::Auth;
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
        Auth::new(session_manager()?).validate_session(token).await
    }

    async fn is_session_usable(&self, token: &str) -> laravel::Result<bool> {
        Auth::new(session_manager()?).is_session_usable(token).await
    }

    async fn is_offline_session(&self, token: Option<&str>) -> laravel::Result<bool> {
        Auth::new(session_manager()?)
            .is_offline_session(token)
            .await
    }

    async fn offline_reconnect_mode(&self, _: &str) -> laravel::Result<Option<String>> {
        Ok(Some("manual".into()))
    }
}

fn view_context() -> Value {
    let config = laravel::config();
    json!({
        "app_name": config.app.name,
        "campus_base": config.section::<PortalConfig>().base_url,
    })
}
