use laravel::model::{Faker, IntoCreate, create, factory};
use laravel::time::Timestamp;
use serde_json::json;

use crate::models::{ExamSubmissionRecord, User};

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            name: fake.name(),
            email: fake.unique().email(),
            email_verified_at: laravel::now(),
            password: "password",
            remember_token: laravel::auth::RememberToken::from(fake.alphanumeric(10)),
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
