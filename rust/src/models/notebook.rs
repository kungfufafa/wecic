use laravel::crypt::Encrypted;
use laravel::db::{self, Builder, Condition};
use laravel::model::{BelongsTo, HasMany, model};
use laravel::numeric::Decimal;
use laravel::time::Timestamp;
use serde::{Serializer, ser::Error};
use serde_json::Value;

use super::{PortalArchivedFile, uses_sqlite};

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
