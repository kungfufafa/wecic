use laravel::http::{Middleware, Next, Request, Response};
use laravel::session::Session;
use laravel::view::{View, view};
use laravel::{Result, abort};
use serde_json::json;

use super::{notebook_ai, protected_view_context};

pub(crate) async fn index(session: Session) -> View {
    let mut context = protected_view_context(&session);
    context["notebookAi"] = notebook_ai::context();
    view("notebook.index", context)
}

pub(crate) async fn show(session: Session, request: Request) -> Result<View> {
    let id = request
        .extension::<NotebookId>()
        .ok_or_else(|| abort(404))?;
    let mut context = protected_view_context(&session);
    context["notebookId"] = json!(id.0);
    context["notebookAi"] = notebook_ai::context();
    context["askModes"] = json!({
        "answer": "Jawab langsung",
        "tutor": "Mode tutor",
        "ringkas": "Ringkas",
    });
    Ok(view("notebook.show", context))
}

pub(crate) async fn review(session: Session) -> View {
    view("notebook.review", protected_view_context(&session))
}

pub(crate) async fn ai_settings(session: Session) -> View {
    view("notebook.ai-settings", protected_view_context(&session))
}

#[derive(Clone, Copy)]
struct NotebookId(i64);

pub(crate) struct NumericNotebookId;

impl Middleware for NumericNotebookId {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let id = request
            .route("id")
            .filter(|id| id.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|id| id.parse().ok())
            .ok_or_else(|| abort(404))?;
        request.extensions_mut().insert(NotebookId(id));
        Ok(next.run(request).await)
    }
}
