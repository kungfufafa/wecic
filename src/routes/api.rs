mod notebook;
mod portal;
mod portal_data;

use laravel::config::Config;
use laravel::prelude::*;
use serde_json::json;

pub fn routes(config: &Config) -> impl FnOnce(&mut Router) + 'static {
    let portal_routes = portal::routes(config);
    let notebook_config = config.clone();
    let portal_data_routes = portal_data::routes(config);
    move |route| {
        route.get("/v1/health", health);
        portal_routes(route);
        notebook::routes(route, &notebook_config);
        portal_data_routes(route);
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "runtime": "laravel-rust",
    }))
}
