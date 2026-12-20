use std::sync::Arc;

use laravel::http::{IntoMiddleware, Response};
use laravel::session::Session;
use laravel::view::{View, view};
use serde_json::Value;

use super::{Campus, protected_view_context};
use crate::http::middleware::{EnsurePortalOnline, PortalSessionMiddleware};
pub(super) use crate::http::portal::{ENDED_SESSION as ENDED, NO_SESSION as MISSING};

pub(crate) async fn password(session: Session) -> View {
    view("auth.password", protected_view_context(&session))
}

pub(super) fn success(message: &str, valid: bool, data: Option<Value>) -> Response {
    crate::http::portal::success(message, data, valid)
}

pub(super) fn failure(status: u16, message: &str, valid: bool) -> Response {
    crate::http::portal::failure(message, status, valid)
}

pub(crate) fn online_session() -> impl IntoMiddleware {
    let campus = Arc::new(Campus);
    (
        PortalSessionMiddleware::new(campus.clone()),
        EnsurePortalOnline::new(campus),
    )
}
