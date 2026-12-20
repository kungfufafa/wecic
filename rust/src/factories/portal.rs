use laravel::model::{Faker, IntoCreate, create, factory};
use laravel::time::{Dates, Timestamp, ToSpan};
use serde_json::{Value, json};

use crate::auth::sanctum::hash_sanctum_token;
use crate::config::services::SanctumConfig;
use crate::models::{
    PersonalAccessToken, PortalArchiveVersion, PortalArchivedFile, PortalMobileSession,
    PortalNotification, PortalOutboxItem, PortalPushToken,
};

use super::owner_hash;

fn sha256_fixture(fake: &mut Faker) -> String {
    let bytes = std::array::from_fn::<_, 32, _>(|_| fake.number(0..=u8::MAX));
    hex::encode(bytes)
}

#[factory(PortalArchiveVersion)]
pub struct PortalArchiveVersionFactory;

impl PortalArchiveVersionFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PortalArchiveVersion> {
        let yesterday = laravel::now().minus(1.day()).timestamp();
        create!(PortalArchiveVersion {
            owner_hash: owner_hash(fake),
            dataset: "skkm",
            params_hash: "d751713988987e9331980363e24189ce",
            params: json!([]),
            content_hash: sha256_fixture(fake),
            payload: json!({"found": true, "entries": [{"name": "Seminar Nasional", "status": "valid"}]}),
            status: PortalArchiveVersion::STATUS_TRUSTED,
            first_seen_at: yesterday,
            last_seen_at: yesterday,
            seen_count: 1,
            trusted_at: yesterday,
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |version, _| version.owner_hash(owner.clone()))
    }

    pub fn with_payload(self, payload: Value) -> Self {
        self.state(move |version, _| version.payload(payload.clone()))
    }

    pub fn suspect(self, findings: Option<Value>) -> Self {
        self.state(move |version, _| {
            let now = laravel::now().timestamp();
            version.status(PortalArchiveVersion::STATUS_SUSPECT)
                .findings(findings.clone().unwrap_or_else(|| json!([{
                    "rule": "count", "label": "Kegiatan SKKM", "message": "Kegiatan SKKM berkurang dari 2 menjadi 1."
                }])))
                .trusted_at(None::<Timestamp>)
                .first_seen_at(now)
                .last_seen_at(now)
        })
    }
}

#[factory(PortalArchivedFile)]
pub struct PortalArchivedFileFactory;

impl PortalArchivedFileFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PortalArchivedFile> {
        let meeting_number: i64 = fake.number(1..=14);
        create!(PortalArchivedFile {
            owner_hash: owner_hash(fake),
            course_key: fake.number(1000..=9999).to_string(),
            course_name: "Basis Data",
            meeting_id: fake.number(100..=999).to_string(),
            meeting_number: meeting_number,
            kind: "modul",
            title: "Normalisasi Data",
            source_url: format!(
                "https://my.cic.ac.id/portal/files/modul/{}.pdf",
                fake.uuid()
            ),
            filename: format!("modul-pertemuan-{meeting_number}.pdf"),
            mime: "application/pdf",
            size: 2048,
            sha256: sha256_fixture(fake),
            archived_at: laravel::now(),
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |file, _| file.owner_hash(owner.clone()))
    }
}

#[factory(PortalMobileSession)]
pub struct PortalMobileSessionFactory;

impl PortalMobileSessionFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PortalMobileSession> {
        create!(PortalMobileSession {
            session_id: fake.unique().alphanumeric(40),
            device_name: "Pixel 8",
        })
    }

    pub fn with_token_used_at(self, last_used_at: Timestamp) -> Self {
        self.after_creating(move |session| async move {
            let config = laravel::config();
            let prefix = &config.section::<SanctumConfig>().token_prefix;
            let token = hash_sanctum_token(&format!("{prefix}{}", laravel::str::random(40)));
            create!(PersonalAccessToken {
                tokenable: &session,
                name: "mobile",
                token: token,
                abilities: json!(["*"]),
                last_used_at: last_used_at,
            })
            .await?;
            Ok(())
        })
    }
}

#[factory(PortalNotification)]
pub struct PortalNotificationFactory;

impl PortalNotificationFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PortalNotification> {
        create!(PortalNotification {
            owner_hash: owner_hash(fake),
            r#type: "announcement_new",
            dataset: "announcements",
            record_key: format!("{}{:08x}", fake.uuid().simple(), fake.number(0..=u32::MAX)),
            dedupe_key: format!("{}{:08x}", fake.uuid().simple(), fake.number(0..=u32::MAX)),
            title: "Jadwal Ujian Tengah Semester Ganjil",
            body: "Ujian berlangsung mulai pekan depan.",
            url: "/announcement",
            urgency: "info",
        })
    }

    pub fn read(self) -> Self {
        self.state(|notice, _| notice.read_at(laravel::now()))
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |notice, _| notice.owner_hash(owner.clone()))
    }
}

#[factory(PortalOutboxItem)]
pub struct PortalOutboxItemFactory;

impl PortalOutboxItemFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PortalOutboxItem> {
        create!(PortalOutboxItem {
            owner_hash: owner_hash(fake),
            action: PortalOutboxItem::ACTION_ASSIGNMENT_UPLOAD,
            payload: json!({
                "courses_id": 9000, "id": 29833, "pertemuan": 2, "meeting_id": 29833,
                "form_values": [], "file_name": "tugas.pdf", "mime_type": "application/pdf"
            }),
            subject: "Pemrograman Web · Tugas pertemuan 2",
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |item, _| item.owner_hash(owner.clone()))
    }

    pub fn with_file(self, name: impl Into<String>, content: impl Into<String>) -> Self {
        let name = name.into();
        let content = content.into();
        self.state(|item, fake| item.file_path(format!("portal-outbox/{}.pdf", fake.uuid())))
            .after_creating(move |mut item| {
                let name = name.clone();
                let content = content.clone();
                async move {
                    if let Some(path) = &item.file_path {
                        laravel::storage::put(path, content).await?;
                        let mut payload = (*item.payload).clone();
                        payload["file_name"] = json!(name);
                        item.update().payload(payload).await?;
                    }
                    Ok(())
                }
            })
    }

    pub fn attendance(
        self,
        course_id: i64,
        module_id: i64,
        meeting_number: Option<i64>,
        code: impl Into<String>,
    ) -> Self {
        let code = code.into();
        self.state(move |item, _| {
            item.action(PortalOutboxItem::ACTION_ATTENDANCE)
                .payload(json!({"courseid": course_id, "modulesid": module_id, "pertemuan": meeting_number, "kode": code, "form_values": []}))
                .subject(format!("Basis Data · Pertemuan {}", meeting_number.map_or_else(|| "-".to_owned(), |number| number.to_string())))
                .deadline_at(laravel::now().end_of_day().expect("valid end of day"))
        })
    }

    pub fn exam_upload(self, exam_id: i64) -> Self {
        self.state(move |item, _| {
            item.action(PortalOutboxItem::ACTION_EXAM_UPLOAD)
                .payload(json!({"id": exam_id, "form_values": [], "file_name": "uts.zip", "mime_type": "application/zip"}))
                .subject("Ujian Basis Data")
        })
    }

    pub fn due_at(self, deadline: Timestamp) -> Self {
        self.state(move |item, _| item.deadline_at(deadline))
    }

    pub async fn queued_with_password(self, password: &str) -> laravel::Result<Self> {
        let hash = laravel::hash::make(password).await?;
        Ok(self.state(move |item, _| item.credential_hash(hash.clone())))
    }

    pub fn confirmed(self) -> Self {
        self.state(|item, _| item.confirmed_at(laravel::now()))
    }

    pub fn sending(self) -> Self {
        self.state(|item, _| {
            item.status(PortalOutboxItem::STATUS_SENDING)
                .confirmed_at(laravel::now())
        })
    }

    pub fn sent(self) -> Self {
        self.state(|item, _| {
            item.status(PortalOutboxItem::STATUS_SENT)
                .attempts(1)
                .sent_at(laravel::now())
        })
    }

    pub fn failed(self, error: impl Into<String>) -> Self {
        let error = error.into();
        self.state(move |item, _| {
            item.status(PortalOutboxItem::STATUS_FAILED)
                .attempts(1)
                .last_error(error.clone())
        })
    }

    pub fn expired(self) -> Self {
        self.state(|item, _| {
            item.status(PortalOutboxItem::STATUS_EXPIRED)
                .deadline_at(laravel::now().minus(1.hour()))
        })
    }
}

#[factory(PortalPushToken)]
pub struct PortalPushTokenFactory;

impl PortalPushTokenFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PortalPushToken> {
        create!(PortalPushToken {
            owner_hash: owner_hash(fake),
            token: format!("ExponentPushToken[{}]", fake.unique().alphanumeric(22)),
            platform: "android",
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |token, _| token.owner_hash(owner.clone()))
    }
}
