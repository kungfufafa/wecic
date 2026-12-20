use laravel::crypt::Encrypted;
use laravel::db::{self, Condition};
use laravel::hash::PasswordHash;
use laravel::model::{
    BelongsTo, Changes, HasMany, Hooks, MorphMany, MorphTo, MorphType, model, morph,
};
use laravel::time::{Dates, Timestamp, ToSpan};
use serde_json::Value;

use super::{User, uses_sqlite};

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
