use laravel::crypt::Encrypted;
use laravel::db::{self, Condition};
use laravel::hash::PasswordHash;
use laravel::model::{
    BelongsTo, Changes, Faker, HasMany, Hooks, IntoCreate, MorphMany, MorphTo, MorphType, create,
    factory, model, morph,
};
use laravel::time::{Dates, Timestamp, ToSpan};
use serde_json::{Value, json};

use crate::auth::sanctum::hash_sanctum_token;
use crate::config::services::SanctumConfig;

use super::{User, owner_hash, uses_sqlite};

#[morph]
pub enum SanctumTokenable {
    PortalMobileSession(PortalMobileSession),
    User(User),
}

#[model(table = "portal_archive_versions")]
pub struct PortalArchiveVersion {
    pub id: i64,
    pub owner_hash: String,
    pub dataset: String,
    pub params_hash: String,
    pub params: Option<Value>,
    pub subject: Option<String>,
    pub content_hash: String,
    #[default]
    pub sighting: i64,
    #[serde(skip)]
    pub payload: Encrypted<Value>,
    #[default]
    pub status: String,
    pub findings: Option<Value>,
    pub first_seen_at: Option<Timestamp>,
    pub last_seen_at: Option<Timestamp>,
    #[default]
    pub seen_count: i64,
    pub trusted_at: Option<Timestamp>,
    pub resolved_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl PortalArchiveVersion {
    pub const STATUS_TRUSTED: &'static str = "trusted";

    pub const STATUS_SUSPECT: &'static str = "suspect";

    pub const STATUS_REJECTED: &'static str = "rejected";

    pub const STATUS_DISMISSED: &'static str = "dismissed";

    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }

    pub fn for_dataset(dataset: &str, params_hash: &str) -> Condition {
        db::all([Self::dataset.eq(dataset), Self::params_hash.eq(params_hash)])
    }

    pub fn trusted() -> Condition {
        db::all([
            Self::status.eq(Self::STATUS_TRUSTED),
            Self::trusted_at.is_not_null(),
        ])
    }
}

#[model(table = "portal_archived_files")]
pub struct PortalArchivedFile {
    pub id: i64,
    pub owner_hash: String,
    pub course_key: Option<String>,
    pub course_name: Option<String>,
    pub meeting_id: Option<String>,
    pub meeting_number: Option<i64>,
    pub kind: String,
    pub title: Option<String>,
    pub source_url: String,
    pub filename: String,
    pub mime: String,
    pub size: i64,
    pub sha256: String,
    pub archived_at: Timestamp,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl PortalArchivedFile {
    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }
}

#[model(
    table = "portal_mobile_sessions",
    morph = "App\\Models\\PortalMobileSession"
)]
pub struct PortalMobileSession {
    pub id: i64,
    #[serde(skip)]
    pub session_id: String,
    pub device_name: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[has_many]
    pub push_tokens: HasMany<PortalPushToken>,
    #[morph_many(PersonalAccessToken::tokenable)]
    pub tokens: MorphMany<PersonalAccessToken>,
}

#[model(table = "portal_notifications")]
pub struct PortalNotification {
    pub id: i64,
    pub owner_hash: String,
    pub r#type: String,
    pub dataset: Option<String>,
    pub record_key: Option<String>,
    pub dedupe_key: String,
    pub title: String,
    pub body: Option<String>,
    pub url: Option<String>,
    #[default]
    pub urgency: String,
    pub created_at: Option<Timestamp>,
    pub read_at: Option<Timestamp>,
}

impl PortalNotification {
    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }

    pub fn unread() -> Condition {
        Self::read_at.is_null()
    }
}

#[model(table = "portal_offline_accounts", hooks)]
pub struct PortalOfflineAccount {
    pub id: i64,
    pub owner_hash: String,
    #[serde(skip)]
    pub password_hash: String,
    #[serde(skip)]
    pub user_info: Option<Encrypted<Value>>,
    #[serde(skip)]
    pub credentials: Option<Encrypted<Value>>,
    pub credentials_rejected_at: Option<Timestamp>,
    pub background_sync_enabled_at: Option<Timestamp>,
    #[default]
    pub last_online_login_at: Timestamp,
    pub last_offline_login_at: Option<Timestamp>,
    pub last_background_sync_at: Option<Timestamp>,
    pub last_background_sync_status: Option<String>,
    pub last_background_sync_error: Option<String>,
    pub last_course_sync_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl Hooks for PortalOfflineAccount {
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if changes.old(Self::credentials_rejected_at).is_some()
            && self.credentials_rejected_at.is_none()
            && !changes.has(Self::password_hash)
        {
            self.password_hash.clear();
        }
        Ok(())
    }
}

impl PortalOfflineAccount {
    pub fn with_usable_credentials(credential_days: i64) -> Condition {
        let cutoff = laravel::now().minus(credential_days.max(1).days());
        let recent_login = if uses_sqlite() {
            db::raw!("julianday(last_online_login_at) >= julianday({cutoff})").into()
        } else {
            Self::last_online_login_at.ge(cutoff)
        };
        db::all([
            Self::credentials.is_not_null(),
            Self::credentials_rejected_at.is_null(),
            Self::background_sync_enabled_at.is_not_null(),
            recent_login,
        ])
    }

    pub const SYNC_SYNCED: &'static str = "synced";

    pub const SYNC_PARTIAL: &'static str = "partial";

    pub const SYNC_FAILED: &'static str = "failed";

    pub const SYNC_UNREACHABLE: &'static str = "unreachable";

    pub const SYNC_REJECTED: &'static str = "rejected";
}

#[model(table = "portal_outbox_items")]
pub struct PortalOutboxItem {
    pub id: i64,
    pub owner_hash: String,
    pub action: String,
    #[serde(skip)]
    pub payload: Encrypted<Value>,
    pub file_path: Option<String>,
    pub subject: Option<String>,
    pub deadline_at: Option<Timestamp>,
    #[default]
    pub status: String,
    #[serde(skip)]
    pub credential_hash: Option<PasswordHash>,
    pub confirmed_at: Option<Timestamp>,
    #[default]
    pub attempts: i64,
    pub last_error: Option<String>,
    pub sent_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl PortalOutboxItem {
    pub const ACTION_ASSIGNMENT_UPLOAD: &'static str = "assignment_upload";

    pub const ACTION_EXAM_UPLOAD: &'static str = "exam_upload";

    pub const ACTION_ATTENDANCE: &'static str = "attendance";

    pub const STATUS_QUEUED: &'static str = "queued";

    pub const STATUS_SENDING: &'static str = "sending";

    pub const STATUS_SENT: &'static str = "sent";

    pub const STATUS_FAILED: &'static str = "failed";

    pub const STATUS_UNVERIFIED: &'static str = "unverified";

    pub const STATUS_EXPIRED: &'static str = "expired";

    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }

    pub const PENDING_STATUSES: [&'static str; 2] = [Self::STATUS_QUEUED, Self::STATUS_SENDING];

    pub fn queued() -> Condition {
        Self::status.eq(Self::STATUS_QUEUED)
    }

    pub fn pending() -> Condition {
        Self::status.is_in(Self::PENDING_STATUSES)
    }
}

#[model(table = "portal_push_tokens")]
pub struct PortalPushToken {
    pub id: i64,
    pub owner_hash: String,
    pub token: String,
    pub platform: Option<String>,
    pub portal_mobile_session_id: Option<i64>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[belongs_to(foreign_key = "portal_mobile_session_id")]
    pub mobile_session: BelongsTo<Option<PortalMobileSession>>,
}

impl PortalPushToken {
    pub const TOKEN_PATTERN: &'static str = r"^Expo(nent)?PushToken\[[A-Za-z0-9_-]{8,200}\]$";

    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }
}

#[model(table = "personal_access_tokens")]
pub struct PersonalAccessToken {
    pub id: i64,
    pub tokenable_type: MorphType<SanctumTokenable>,
    pub tokenable_id: i64,
    pub name: String,
    #[serde(skip)]
    pub token: String,
    pub abilities: Option<Value>,
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[morph_to]
    pub tokenable: MorphTo<SanctumTokenable>,
}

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
