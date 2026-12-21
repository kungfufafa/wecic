use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::time::Timestamp;
use serde_json::Value;

#[model(table = "users", morph = "App\\Models\\User")]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub email_verified_at: Option<Timestamp>,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(table = "exam_submission_records")]
pub struct ExamSubmissionRecord {
    pub id: i64,
    pub username: Option<String>,
    pub exam_id: i64,
    pub record_key: Option<String>,
    pub submission_id: Option<i64>,
    pub file_url: Option<String>,
    pub file_name: Option<String>,
    pub delete_url: Option<String>,
    pub uploaded_at_label: Option<String>,
    pub exam_type: Option<String>,
    pub description: Option<String>,
    #[default]
    pub source: String,
    pub metadata: Option<Value>,
    pub last_seen_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}
