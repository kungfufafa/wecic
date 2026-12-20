pub(crate) mod assistant;
pub(crate) mod auth;
pub(crate) mod consent;
pub(crate) mod courses;
mod ingestion;
mod library;
pub(crate) mod messages;
pub(crate) mod notebooks;
pub(crate) mod review;
pub(crate) mod settings;
pub(crate) mod sources;

const STUDIO_KINDS: [&str; 8] = [
    "summary",
    "study_guide",
    "assignment_plan",
    "faq",
    "glossary",
    "quiz",
    "flashcards",
    "mind_map",
];
const STUDIO_LABELS: [&str; 8] = [
    "Ringkasan",
    "Panduan belajar",
    "Kerangka tugas",
    "Tanya jawab (FAQ)",
    "Glosarium",
    "Kuis",
    "Flashcard",
    "Peta konsep",
];

use laravel::http::{Json, Request, Response};
use laravel::time::Timestamp;
use laravel::{Result, report};
use serde_json::{Value, json};

use crate::models::Notebook;

fn route_id(request: &Request, name: &str) -> Option<i64> {
    let value = request.route(name)?;
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
}

async fn owned_notebook(request: &Request, id: i64) -> Result<Option<Notebook>> {
    let owner = auth::owner(request).await?;
    Notebook::query()
        .filter(Notebook::for_owner(&owner) & Notebook::id.eq(id))
        .first()
        .await
}

async fn input(request: &mut Request) -> Result<Value> {
    request.load_input().await?;
    request.parse()
}

fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn boolean(value: &Value) -> Option<bool> {
    value.as_bool().or(match (value.as_i64(), value.as_str()) {
        (Some(1), _) | (_, Some("1")) => Some(true),
        (Some(0), _) | (_, Some("0")) => Some(false),
        _ => None,
    })
}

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

fn invalid<K: AsRef<str>>(fields: &[(K, &str)]) -> Response {
    let errors = fields
        .iter()
        .fold(serde_json::Map::new(), |mut errors, (key, message)| {
            errors.insert(key.as_ref().to_owned(), json!([message]));
            errors
        });
    Response::new(Json(json!({
        "status": "error",
        "message": fields.first().map_or("Validation failed.", |(_, message)| message),
        "errors": errors
    })))
    .with_status(422)
}
