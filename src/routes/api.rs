use laravel::prelude::*;
use serde_json::json;

pub fn routes(route: &mut Router) {
    route.get("/v1/health", health);
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "runtime": "laravel-rust",
    }))
}
