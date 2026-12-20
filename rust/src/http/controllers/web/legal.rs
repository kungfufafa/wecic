use laravel::view::{View, view};

use super::{notebook_ai, view_context};

pub(crate) async fn privacy() -> View {
    legal_view("legal.privacy").await
}

pub(crate) async fn support() -> View {
    legal_view("legal.support").await
}

pub(crate) async fn data_deletion() -> View {
    legal_view("legal.data-deletion").await
}

async fn legal_view(template: &str) -> View {
    let mut context = view_context();
    let mut ai = notebook_ai::context();
    let key = ai["consent_key"].as_str().unwrap_or("unknown");
    ai["past_processors"] = serde_json::json!(notebook_ai::past_processors(key).await);
    context["notebookAi"] = ai;
    view(template, context)
}
