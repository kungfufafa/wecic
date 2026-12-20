use std::sync::Arc;

use laravel::http::{IntoMiddleware, Request, Response};
use laravel::view::{View, view};
use serde_json::Value;

use super::Campus;
use crate::http::middleware::{EnsurePortalOnline, PortalSessionMiddleware};
pub(super) use crate::http::portal::{ENDED_SESSION as ENDED, NO_SESSION as MISSING};
use crate::http::web_portal::view_context;

pub(crate) async fn password(request: Request) -> laravel::Result<View> {
    Ok(view("auth.password", view_context(&request)?))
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
