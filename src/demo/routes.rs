use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use laravel::axum::extract::ConnectInfo;
use laravel::config::Config;
use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;
use laravel::routing::Routing;
use laravel::session::Session;
use serde_json::{Value, json};

use super::Mode;
use crate::config::portal::PortalConfig;
use crate::portal::{PortalClient, PortalSessionManager};

pub(crate) fn register_routes(routing: &mut Routing, config: &Config) {
    match Mode::from_config(config) {
        Some(Mode::Demo) => {
            routing.web(|route| {
                route.post("/__demo/session", start_demo);
            });
        }
        Some(Mode::E2e) => {
            routing.web(|route| {
                route
                    .prefix("/__e2e")
                    .without_middleware::<PreventRequestForgery>()
                    .group(|route| {
                        route.post("/session", start_e2e);
                        route.delete("/session", end_e2e);
                    });
            });
        }
        None => {}
    }
}

async fn start_demo(session: Session, request: Request) -> laravel::Result<Response> {
    laravel::abort_unless(Mode::current() == Some(Mode::Demo), StatusCode::NOT_FOUND)?;
    let payload = start_session(Mode::Demo, &session).await?;
    let accepts_any = request
        .acceptable_types()
        .first()
        .is_none_or(|kind| matches!(kind.as_str(), "*/*" | "*"));
    if request.wants_json()
        || (request.ajax() && request.header("x-pjax").is_none_or(str::is_empty) && accepts_any)
    {
        Ok((StatusCode::CREATED, Json(payload)).into_response())
    } else {
        Ok(Redirect::to("/dashboard").into_response())
    }
}

async fn start_e2e(
    session: Session,
    request: Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    require_e2e(&request)?;
    Ok((
        StatusCode::CREATED,
        Json(start_session(Mode::E2e, &session).await?),
    ))
}

async fn end_e2e(session: Session, request: Request) -> laravel::Result<StatusCode> {
    require_e2e(&request)?;
    remove_previous(&session_manager()?, &session).await?;
    session.invalidate()?;
    Ok(StatusCode::NO_CONTENT)
}

fn require_e2e(request: &Request) -> laravel::Result<()> {
    let loopback = |ip| {
        matches!(
            ip,
            IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST)
        )
    };
    let loopback = loopback(request.ip())
        && request
            .extension::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| loopback(peer.0.ip()));
    laravel::abort_unless(
        Mode::current() == Some(Mode::E2e) && loopback,
        StatusCode::NOT_FOUND,
    )
}

async fn start_session(mode: Mode, session: &Session) -> laravel::Result<Value> {
    let sessions = session_manager()?;
    remove_previous(&sessions, session).await?;
    session.regenerate()?;
    let id = session.id();
    let (token, campus) = sessions
        .create_sandbox_session(mode, id.clone())
        .await
        .map_err(|_| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))?;
    session.put("campus_session_token", token);
    session.put("campus_user_info", &campus.user_info);
    session.put("campus_offline", false);
    session.put("campus_offline_reconnect", Value::Null);
    Ok(json!({ "session_id": id, "user_info": campus.user_info }))
}

fn session_manager() -> laravel::Result<PortalSessionManager> {
    let config = laravel::config();
    PortalClient::new(config.section::<PortalConfig>().clone())
        .map(PortalSessionManager::new)
        .map_err(|_| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))
}

async fn remove_previous(
    sessions: &PortalSessionManager,
    session: &Session,
) -> laravel::Result<()> {
    if let Some(token) = session
        .get::<String>("campus_session_token")
        .filter(|token| !token.is_empty())
    {
        sessions
            .destroy_session_locally(&token)
            .await
            .map_err(|_| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))?;
    }
    Ok(())
}
