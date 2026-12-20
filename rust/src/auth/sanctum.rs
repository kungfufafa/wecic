use std::sync::Arc;

use laravel::Result;
use laravel::auth::{Authenticatable, RequestGuard};
use laravel::http::Request;
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::services::SanctumConfig;
use crate::http::middleware::{PortalSession, StartPortalSession};

#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
mod database;
#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
pub use database::DatabaseMobileTokens;

/// Parsed representation of a Laravel Sanctum bearer token.
///
/// Sanctum issues tokens in the form `<id>|<plaintext>` (for wecic, `<id>|mycic_<random>`),
/// and stores `hash('sha256', $plaintext)` as lowercase hex in `personal_access_tokens.token`.
/// Legacy/unprefixed lookups without `|` are also supported by Sanctum's `findToken()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSanctumToken<'a> {
    pub id: Option<i64>,
    pub plain_text: &'a str,
}

impl<'a> ParsedSanctumToken<'a> {
    /// Parses a raw bearer token string using the same rules as `PersonalAccessToken::findToken`.
    #[must_use]
    pub fn parse(raw: &'a str) -> Option<Self> {
        if raw.is_empty() || raw.len() > 255 {
            return None;
        }

        if let Some((id_str, plain_text)) = raw.split_once('|') {
            if !id_str.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let id = id_str.parse::<i64>().ok().filter(|&id| id > 0)?;
            if plain_text.is_empty() {
                return None;
            }

            Some(Self {
                id: Some(id),
                plain_text,
            })
        } else {
            Some(Self {
                id: None,
                plain_text: raw,
            })
        }
    }

    /// Computes the lowercase hex SHA-256 hash matching PHP's `hash('sha256', $plainTextToken)`.
    #[must_use]
    pub fn token_hash(&self) -> String {
        hash_sanctum_token(self.plain_text)
    }

    /// Verifies this parsed token against a stored `personal_access_tokens.token` hex digest
    /// using constant-time byte comparison (matching PHP's `hash_equals`).
    #[must_use]
    pub fn matches_stored_hash(&self, stored_hash: &str) -> bool {
        bool::from(self.token_hash().as_bytes().ct_eq(stored_hash.as_bytes()))
    }
}

/// Computes the SHA-256 lowercase hex digest of a Sanctum plain-text token.
#[must_use]
pub fn hash_sanctum_token(plain_text: &str) -> String {
    let digest = Sha256::digest(plain_text.as_bytes());
    hex::encode(digest)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileSession {
    pub id: i64,
    pub session_id: String,
}

pub struct AccessToken {
    pub id: i64,
    pub token_hash: String,
    pub session: MobileSession,
    pub created_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub last_used_at: Option<Timestamp>,
}

pub trait MobileTokenStore: Send + Sync + 'static {
    fn find_by_id(&self, id: i64) -> impl Future<Output = Result<Option<AccessToken>>> + Send;
    fn find_by_hash(&self, hash: &str) -> impl Future<Output = Result<Option<AccessToken>>> + Send;
    fn touch(&self, id: i64, now: Timestamp) -> impl Future<Output = Result<()>> + Send;
    fn revoke_stale(&self, session: &MobileSession) -> impl Future<Output = Result<()>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SanctumUser {
    Web { session_id: String },
    Mobile(MobileSession),
}

impl Authenticatable for SanctumUser {
    type Id = String;

    fn auth_id(&self) -> String {
        match self {
            Self::Web { session_id } => session_id.clone(),
            Self::Mobile(session) => session.session_id.clone(),
        }
    }

    fn auth_password(&self) -> Option<&laravel::hash::PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

pub struct SanctumGuard<S> {
    store: Arc<S>,
    expiration_minutes: Option<u64>,
}

impl<S> Clone for SanctumGuard<S> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            expiration_minutes: self.expiration_minutes,
        }
    }
}

impl<S: MobileTokenStore> SanctumGuard<S> {
    pub fn new(store: S, config: &SanctumConfig) -> Self {
        Self {
            store: Arc::new(store),
            expiration_minutes: config.expiration_minutes,
        }
    }

    pub async fn resolve_mobile(&self, bearer: Option<&str>) -> Result<Option<MobileSession>> {
        let Some(parsed) = bearer.and_then(ParsedSanctumToken::parse) else {
            return Ok(None);
        };
        let token = match parsed.id {
            Some(id) => self.store.find_by_id(id).await?,
            None => self.store.find_by_hash(&parsed.token_hash()).await?,
        };
        let Some(token) = token.filter(|token| parsed.matches_stored_hash(&token.token_hash))
        else {
            return Ok(None);
        };
        let now = laravel::now().timestamp();
        if token.expires_at.is_some_and(|expiry| expiry <= now)
            || self.expiration_minutes.is_some_and(|minutes| {
                token.created_at.is_some_and(|created| {
                    let age = now.duration_since(created);
                    created <= now && age.as_secs().unsigned_abs() >= minutes.saturating_mul(60)
                })
            })
        {
            return Ok(None);
        }
        if token.last_used_at.is_none_or(|used| {
            now.duration_since(used) > laravel::time::SignedDuration::from_secs(60)
        }) {
            self.store.touch(token.id, now).await?;
        }
        Ok(Some(token.session))
    }

    pub async fn revoke_stale(&self, session: &MobileSession) -> Result<()> {
        self.store.revoke_stale(session).await
    }
}

pub(crate) fn bearer_token(request: &Request) -> Option<&str> {
    let header = request.header("authorization")?;
    let start = header.to_ascii_lowercase().rfind("bearer ")? + "bearer ".len();
    Some(header[start..].split(',').next().unwrap_or_default())
}

impl<S: MobileTokenStore> RequestGuard for SanctumGuard<S> {
    type User = SanctumUser;

    async fn user(&self, request: &mut Request) -> Result<Option<Self::User>> {
        if StartPortalSession::is_token_request(request) {
            return Ok(StartPortalSession::mobile_session(request).map(SanctumUser::Mobile));
        }
        if let Some(session) =
            PortalSession::of(request).filter(|session| session.has_campus_token())
        {
            return Ok(Some(SanctumUser::Web {
                session_id: session.id(),
            }));
        }
        Ok(self
            .resolve_mobile(bearer_token(request))
            .await?
            .map(SanctumUser::Mobile))
    }
}
