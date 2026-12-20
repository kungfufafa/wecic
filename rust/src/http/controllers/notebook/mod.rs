pub(crate) mod auth;
pub(crate) mod consent;
pub(crate) mod review;
pub(crate) mod settings;

use laravel::http::{Json, Response};
use laravel::time::Timestamp;
use laravel::{Result, report};
use serde_json::{Value, json};

pub(super) fn iso(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

fn status(code: u16, message: impl AsRef<str>, data: Option<Value>) -> Response {
    let mut body = json!({
        "status": if code < 400 { "success" } else { "error" },
        "message": message.as_ref(),
        "meta": { "timestamp": iso(laravel::now().timestamp()), "campus_session_valid": code != 500 }
    });
    if let Some(data) = data {
        body["data"] = data;
    }
    Response::new(Json(body)).with_status(code)
}

fn finish(result: Result<Response>, prefix: &str) -> Response {
    result.unwrap_or_else(|error| {
        report(error);
        status(500, format!("{prefix}. Coba lagi beberapa saat."), None)
    })
}

fn invalid(fields: &[(&str, &str)]) -> Response {
    let errors = fields
        .iter()
        .fold(serde_json::Map::new(), |mut errors, (key, message)| {
            errors.insert((*key).to_owned(), json!([message]));
            errors
        });
    Response::new(Json(json!({
        "status": "error",
        "message": fields.first().map_or("Validation failed.", |(_, message)| message),
        "errors": errors
    })))
    .with_status(422)
}
