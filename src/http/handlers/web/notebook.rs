use laravel::http::{Middleware, Next, Request, Response};
use laravel::view::{View, view};
use laravel::{Result, abort};
use serde_json::json;

use super::notebook_ai;
use crate::http::handlers::web_portal::view_context;

pub(crate) async fn index(request: Request) -> Result<View> {
    let mut context = view_context(&request)?;
    context["notebookAi"] = notebook_ai::context();
    Ok(view("notebook.index", context))
}

pub(crate) async fn show(request: Request) -> Result<View> {
    let id = request
        .extension::<NotebookId>()
        .ok_or_else(|| abort(404))?;
    let mut context = view_context(&request)?;
    context["notebookId"] = json!(id.0);
    context["notebookAi"] = notebook_ai::context();
    context["askModes"] = json!({
        "answer": "Jawab langsung",
        "tutor": "Mode tutor",
        "ringkas": "Ringkas",
    });
    Ok(view("notebook.show", context))
}

pub(crate) async fn review(request: Request) -> Result<View> {
    Ok(view("notebook.review", view_context(&request)?))
}

pub(crate) async fn ai_settings(request: Request) -> Result<View> {
    Ok(view("notebook.ai-settings", view_context(&request)?))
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
