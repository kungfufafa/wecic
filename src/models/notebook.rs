use laravel::crypt::Encrypted;
use laravel::db::{self, Builder, Condition};
use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::numeric::Decimal;
use laravel::time::{Dates, Timestamp, ToSpan};
use serde::{Serializer, ser::Error};
use serde_json::{Value, json};

use crate::config::{notebook::NotebookConfig, services::ServicesConfig};

use super::{PortalArchivedFile, owner_hash, uses_sqlite};

fn serialize_ease<S: Serializer>(ease: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_f64(ease.to_string().parse().map_err(S::Error::custom)?)
}

#[model(table = "notebooks")]
pub struct Notebook {
    pub id: i64,
    pub owner_hash: String,
    pub title: String,
    #[default]
    pub kind: String,
    pub course_key: Option<String>,
    pub course_name: Option<String>,
    pub course_code: Option<String>,
    pub lecturer_name: Option<String>,
    pub class_params: Option<Value>,
    pub context_source_ids: Option<Value>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[has_many]
    pub sources: HasMany<NotebookSource>,
    #[has_many]
    pub chunks: HasMany<NotebookChunk>,
    #[has_many]
    pub messages: HasMany<NotebookMessage>,
    #[has_many]
    pub review_cards: HasMany<NotebookReviewCard>,
    #[has_many]
    pub dismissals: HasMany<NotebookDismissal>,
}

impl Notebook {
    pub const KIND_COURSE: &'static str = "course";

    pub const KIND_CUSTOM: &'static str = "custom";

    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }

    pub fn meeting_sources(&self) -> Builder<NotebookSource> {
        self.sources()
            .filter(NotebookSource::kind.eq(NotebookSource::KIND_MEETING))
    }

    pub fn course(course_key: &str) -> Condition {
        db::all([
            Self::kind.eq(Self::KIND_COURSE),
            Self::course_key.eq(course_key),
        ])
    }
}

#[model(table = "notebook_sources")]
pub struct NotebookSource {
    pub id: i64,
    pub notebook_id: i64,
    pub kind: String,
    pub portal_archived_file_id: Option<i64>,
    pub archived_source_url: Option<String>,
    pub meeting_id: Option<String>,
    pub meeting_number: Option<i64>,
    pub title: String,
    pub mime: Option<String>,
    pub disk_path: Option<String>,
    #[default]
    pub status: String,
    pub error: Option<String>,
    pub summary: Option<String>,
    pub topics: Option<Value>,
    pub suggested_questions: Option<Value>,
    #[default]
    pub char_count: i64,
    pub page_count: Option<i64>,
    #[default]
    pub truncated: bool,
    pub queued_at: Option<Timestamp>,
    pub requested_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[belongs_to]
    pub notebook: BelongsTo<Notebook>,
    #[belongs_to(foreign_key = "portal_archived_file_id")]
    pub archived_file: BelongsTo<Option<PortalArchivedFile>>,
    #[has_many]
    pub chunks: HasMany<NotebookChunk>,
}

impl NotebookSource {
    pub const KIND_ARCHIVED_FILE: &'static str = "archived_file";

    pub const KIND_UPLOAD: &'static str = "upload";

    pub const KIND_TEXT: &'static str = "text";

    pub const KIND_MEETING: &'static str = "meeting";

    pub const STATUS_PENDING: &'static str = "pending";

    pub const STATUS_PROCESSING: &'static str = "processing";

    pub const STATUS_READY: &'static str = "ready";

    pub const STATUS_FAILED: &'static str = "failed";

    pub const STALLED_AFTER_SECONDS: usize = 900;

    pub const QUEUED_STALLED_AFTER_SECONDS: usize = 3600;
}

#[model(table = "notebook_chunks")]
pub struct NotebookChunk {
    pub id: i64,
    pub notebook_source_id: i64,
    pub notebook_id: i64,
    pub position: i64,
    pub page: Option<i64>,
    pub content: String,
    #[belongs_to(foreign_key = "notebook_source_id")]
    pub source: BelongsTo<NotebookSource>,
}

#[model(table = "notebook_messages")]
pub struct NotebookMessage {
    pub id: i64,
    pub notebook_id: i64,
    pub role: String,
    #[default]
    pub kind: String,
    pub content: String,
    pub citations: Option<Value>,
    pub context: Option<Value>,
    #[default]
    pub pinned: bool,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[belongs_to]
    pub notebook: BelongsTo<Notebook>,
}

impl NotebookMessage {
    pub const ROLE_USER: &'static str = "user";

    pub const ROLE_ASSISTANT: &'static str = "assistant";

    pub const KIND_CHAT: &'static str = "chat";

    pub const KIND_NOTE: &'static str = "note";

    pub const MAX_NOTE_CHARS: usize = 10000;
}

#[model(table = "notebook_dismissals")]
pub struct NotebookDismissal {
    pub id: i64,
    pub notebook_id: i64,
    pub kind: String,
    pub reference: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[belongs_to]
    pub notebook: BelongsTo<Notebook>,
}

impl NotebookDismissal {
    pub const KIND_ARCHIVED_FILE: &'static str = "archived_file";

    pub const KIND_MEETING: &'static str = "meeting";
}

#[model(table = "notebook_review_cards")]
pub struct NotebookReviewCard {
    pub id: i64,
    pub notebook_id: i64,
    pub notebook_message_id: Option<i64>,
    pub item_index: Option<i64>,
    pub front: String,
    pub back: String,
    pub citations: Option<Value>,
    pub topic: Option<String>,
    pub meeting_number: Option<i64>,
    #[default]
    pub due_at: Timestamp,
    #[default]
    pub interval_days: i64,
    #[default]
    #[serde(serialize_with = "serialize_ease")]
    pub ease: Decimal,
    #[default]
    pub reps: i64,
    #[default]
    pub lapses: i64,
    pub first_reviewed_at: Option<Timestamp>,
    pub last_reviewed_at: Option<Timestamp>,
    #[default]
    pub suspended: bool,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    #[belongs_to]
    pub notebook: BelongsTo<Notebook>,
}

impl NotebookReviewCard {
    pub const MAX_SIDE_CHARS: usize = 2000;

    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::notebook_id.is_in(
            Notebook::query()
                .filter(Notebook::for_owner(owner_hash))
                .select_column(Notebook::id),
        )
    }

    pub fn due(now: Timestamp) -> Condition {
        let due = if uses_sqlite() {
            db::raw!("julianday(due_at) <= julianday({now})").into()
        } else {
            Self::due_at.le(now)
        };
        Self::suspended.eq(false) & due
    }
}

#[model(table = "notebook_ai_consents")]
pub struct NotebookAiConsent {
    pub id: i64,
    pub owner_hash: String,
    pub provider: Option<String>,
    pub granted_at: Option<Timestamp>,
    pub withdrawn_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl NotebookAiConsent {
    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }
}

#[model(table = "notebook_ai_settings")]
pub struct NotebookAiSetting {
    pub id: i64,
    pub owner_hash: String,
    pub provider: Option<String>,
    #[serde(skip)]
    pub gemini_api_key: Option<Encrypted<String>>,
    #[serde(skip)]
    pub anthropic_api_key: Option<Encrypted<String>>,
    #[serde(skip)]
    pub openai_api_key: Option<Encrypted<String>>,
    pub openai_base_url: Option<String>,
    pub openai_model: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl NotebookAiSetting {
    pub fn for_owner(owner_hash: &str) -> Condition {
        Self::owner_hash.eq(owner_hash)
    }
}

#[factory(Notebook)]
pub struct NotebookFactory;

impl NotebookFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Notebook> {
        create!(Notebook {
            owner_hash: owner_hash(fake),
            title: "Belajar Basis Data",
            kind: Notebook::KIND_CUSTOM,
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |notebook, _| notebook.owner_hash(owner.clone()))
    }

    pub fn course(self, course_key: impl Into<String>) -> Self {
        let course_key = course_key.into();
        self.state(move |notebook, _| {
            notebook
                .kind(Notebook::KIND_COURSE)
                .title("Basis Data")
                .course_key(course_key.clone())
                .course_name("Basis Data")
                .course_code("UC01024011")
                .lecturer_name("Dosen A")
                .class_params(json!({"id": "2265", "dosen_id": "5240", "course_id": course_key}))
        })
    }
}

#[factory(NotebookDismissal)]
pub struct NotebookDismissalFactory;

impl NotebookDismissalFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<NotebookDismissal> {
        create!(NotebookDismissal {
            notebook: Notebook::factory().course("8810"),
            kind: NotebookDismissal::KIND_ARCHIVED_FILE,
            reference: format!(
                "https://my.cic.ac.id/portal/files/modul/modul-{:04}.pdf",
                fake.unique().number(0..=9999)
            ),
        })
    }

    pub fn meeting(self, meeting_id: Option<String>) -> Self {
        self.state(move |dismissal, fake| {
            dismissal.kind(NotebookDismissal::KIND_MEETING).reference(
                meeting_id
                    .clone()
                    .unwrap_or_else(|| fake.unique().number(400..=499).to_string()),
            )
        })
    }
}

#[factory(NotebookMessage)]
pub struct NotebookMessageFactory;

impl NotebookMessageFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<NotebookMessage> {
        create!(NotebookMessage {
            notebook: Notebook::factory(),
            role: NotebookMessage::ROLE_ASSISTANT,
            kind: NotebookMessage::KIND_CHAT,
            content: "Normalisasi mengurangi redundansi data [1].",
            citations: json!([]),
            pinned: false,
        })
    }
}

#[factory(NotebookSource)]
pub struct NotebookSourceFactory;

impl NotebookSourceFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<NotebookSource> {
        create!(NotebookSource {
            notebook: Notebook::factory(),
            kind: NotebookSource::KIND_TEXT,
            title: "Catatan normalisasi",
            mime: "text/plain",
            status: NotebookSource::STATUS_READY,
            char_count: 0,
        })
    }

    pub fn pending(self) -> Self {
        self.state(|source, _| source.status(NotebookSource::STATUS_PENDING))
    }

    pub fn with_guide(self, questions: Option<Vec<String>>) -> Self {
        self.state(move |source, _| {
            source
                .summary("Sumber ini membahas normalisasi basis data.")
                .topics(json!(["Normalisasi", "Redundansi", "Bentuk normal"]))
                .suggested_questions(questions.as_ref().map_or_else(
                    || {
                        json!([
                            "Mengapa normalisasi mengurangi redundansi?",
                            "Apa beda 2NF dan 3NF?",
                            "Bagaimana contoh tabel yang belum normal?",
                        ])
                    },
                    |questions| json!(questions),
                ))
        })
    }
}

#[factory(NotebookReviewCard)]
pub struct NotebookReviewCardFactory;

impl NotebookReviewCardFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<NotebookReviewCard> {
        create!(NotebookReviewCard {
            notebook: Notebook::factory(),
            front: format!("{}?", fake.sentence().trim_end_matches('.')),
            back: fake.sentence(),
            citations: json!([]),
            due_at: laravel::now(),
        })
    }

    pub fn learned(self, interval: i64) -> Self {
        self.state(move |card, _| {
            let now = laravel::now();
            card.interval_days(interval)
                .reps(2)
                .first_reviewed_at(now.minus((interval + 1).days()))
                .last_reviewed_at(now.minus(interval.days()))
                .due_at(now)
        })
    }

    pub fn suspended(self) -> Self {
        self.state(|card, _| card.suspended(true))
    }
}

#[factory(NotebookAiConsent)]
pub struct NotebookAiConsentFactory;

impl NotebookAiConsentFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<NotebookAiConsent> {
        create!(NotebookAiConsent {
            owner_hash: owner_hash(fake),
            provider: configured_consent_key(),
            granted_at: laravel::now(),
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |consent, _| consent.owner_hash(owner.clone()))
    }

    pub fn for_provider(self, provider: Option<String>) -> Self {
        self.state(move |consent, _| consent.provider(provider.clone()))
    }

    pub fn legacy(self) -> Self {
        self.for_provider(None)
    }

    pub fn withdrawn(self) -> Self {
        self.state(|consent, _| {
            consent
                .granted_at(None::<Timestamp>)
                .withdrawn_at(laravel::now())
        })
    }
}

fn configured_consent_key() -> String {
    let config = laravel::config();
    let ai = &config.section::<NotebookConfig>().ai;
    let services = config.section::<ServicesConfig>();
    fn recipient(provider: &str, services: &ServicesConfig) -> (&'static str, String) {
        let (driver, url, own_host, free) = match provider.trim() {
            "gemini" => (
                "gemini",
                &services.gemini.base_url,
                "generativelanguage.googleapis.com",
                services.gemini.free_tier,
            ),
            "anthropic" => (
                "anthropic",
                &services.anthropic.base_url,
                "api.anthropic.com",
                false,
            ),
            "openai" | "openai_compatible" => (
                "openai",
                &services.openai_compatible.base_url,
                "",
                services.openai_compatible.free_tier,
            ),
            other => panic!("Unknown notebook AI provider: {other}"),
        };
        let host = url.split_once("://").map(|(_, remainder)| {
            let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
            let host_port = authority.rsplit('@').next().unwrap_or_default();
            if let Some((ipv6, _)) = host_port
                .strip_prefix('[')
                .and_then(|ip| ip.split_once(']'))
            {
                format!("[{ipv6}]").to_ascii_lowercase()
            } else {
                host_port
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
            }
        });
        let mut key = driver.to_owned();
        if let Some(host) = host.filter(|host| !host.is_empty() && host != own_host) {
            key.push('@');
            key.push_str(&host);
        }
        if free {
            key.push_str(":free");
        }
        (driver, key)
    }
    let chat = ai.provider.to_ascii_lowercase();
    let ingest = ai
        .ingest_provider
        .as_deref()
        .unwrap_or(&chat)
        .to_ascii_lowercase();
    let (chat_driver, mut key) = recipient(&chat, services);
    let (ingest_driver, ingest_key) = recipient(&ingest, services);
    if chat_driver != ingest_driver {
        key.push('+');
        key.push_str(&ingest_key);
    }
    key
}

#[factory(NotebookAiSetting)]
pub struct NotebookAiSettingFactory;

impl NotebookAiSettingFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<NotebookAiSetting> {
        create!(NotebookAiSetting {
            owner_hash: owner_hash(fake)
        })
    }

    pub fn for_owner(self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.state(move |setting, _| setting.owner_hash(owner.clone()))
    }

    pub fn gemini(self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.state(move |setting, _| setting.provider("gemini").gemini_api_key(key.clone()))
    }

    pub fn anthropic(self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.state(move |setting, _| setting.provider("anthropic").anthropic_api_key(key.clone()))
    }

    pub fn open_ai(
        self,
        key: impl Into<String>,
        base_url: Option<String>,
        model: Option<String>,
    ) -> Self {
        let key = key.into();
        self.state(move |setting, _| {
            setting
                .provider("openai")
                .openai_api_key(key.clone())
                .openai_base_url(base_url.clone())
                .openai_model(model.clone())
        })
    }
}
