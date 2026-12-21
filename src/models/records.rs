use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::{Value, json};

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

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            name: fake.name(),
            email: fake.unique().email(),
            email_verified_at: laravel::now(),
            password: "password",
            remember_token: RememberToken::from(fake.alphanumeric(10)),
        })
    }

    pub fn unverified(self) -> Self {
        self.state(|user, _| user.email_verified_at(None::<Timestamp>))
    }
}

#[factory(ExamSubmissionRecord)]
pub struct ExamSubmissionRecordFactory;

impl ExamSubmissionRecordFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<ExamSubmissionRecord> {
        let exam_id: i64 = fake.number(8800..=9300);
        let submission_id: i64 = fake.number(120000..=140000);
        let filename = format!(
            "{exam_id}-UTS-20990000001-{:03x}.pdf",
            fake.number(0..=4095)
        );
        create!(ExamSubmissionRecord {
            username: "20990000001",
            exam_id: exam_id,
            submission_id: submission_id,
            file_url: format!("https://my.cic.ac.id/portal/files/tugasmhs/{filename}"),
            file_name: filename,
            delete_url: format!(
                "https://my.cic.ac.id/portal/sipandai/?mod=sipandai&act=jobdelujian&id={submission_id}"
            ),
            uploaded_at_label: "Rabu, 20 Mei 2026",
            exam_type: "UTS / Reguler",
            description: "-",
            source: "detail",
            metadata: json!([]),
            last_seen_at: laravel::now(),
        })
    }
}
