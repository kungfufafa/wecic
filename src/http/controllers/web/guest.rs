use laravel::prelude::*;
use laravel::session::Session;
use serde_json::json;

use super::{Campus, forget_campus, token, view_context};
use crate::demo::Mode;
use crate::http::middleware::PortalSessionStatus;

pub(crate) async fn home(session: Session) -> Redirect {
    let Some(token) = token(&session) else {
        return Redirect::to("/login");
    };
    match Campus.validate_session(&token).await {
        Ok(false) => {
            forget_campus(&session);
            Redirect::to("/login")
        }
        Ok(true) | Err(_) => Redirect::to("/dashboard"),
    }
}

pub(crate) async fn login(session: Session) -> Response {
    let mut context = view_context();
    if let Some(token) = token(&session) {
        match Campus.validate_session(&token).await {
            Ok(true) => return Redirect::to("/dashboard").into_response(),
            Ok(false) => forget_campus(&session),
            Err(_) => context["sessionUnchecked"] = json!(true),
        }
    }
    if Mode::current() == Some(Mode::Demo) {
        context["demoSignInUrl"] = json!("/__demo/session");
    }
    view("auth.login", context).into_response()
}
