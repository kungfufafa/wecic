use jiff::Timestamp;
use laravel::http::Request;
use laravel::{Result, cache};
use sha2::{Digest, Sha256};

use crate::auth::sanctum::hash_sanctum_token;
use crate::config::portal::PortalConfig;
use crate::http::middleware::{PortalSession, PortalSessionStatus};
use crate::portal::{PortalClient, PortalSessionManager};

pub(crate) struct CampusStatus(PortalSessionManager);

impl CampusStatus {
    pub(crate) fn new(config: &PortalConfig) -> Result<Self> {
        let client = PortalClient::new(config.clone()).map_err(laravel::Error::from)?;
        Ok(Self(PortalSessionManager::new(client)))
    }
}

impl PortalSessionStatus for CampusStatus {
    async fn validate_session(&self, token: &str) -> Result<bool> {
        Ok(self.0.validate_session(token).await?)
    }

    async fn is_session_usable(&self, token: &str) -> Result<bool> {
        Ok(self
            .0
            .get_session(token)
            .await?
            .is_some_and(|session| session.is_active && session.expires_at > Timestamp::now()))
    }

    async fn is_offline_session(&self, token: Option<&str>) -> Result<bool> {
        match token {
            Some(token) => Ok(self
                .0
                .get_session(token)
                .await?
                .is_some_and(|session| session.is_offline)),
            None => Ok(false),
        }
    }

    async fn offline_reconnect_mode(&self, _token: &str) -> Result<Option<String>> {
        Ok(None)
    }
}

pub(super) fn token(request: &Request) -> Result<String> {
    PortalSession::of(request)
        .and_then(|session| session.get("campus_session_token"))
        .ok_or_else(|| laravel::abort(401))
}

pub(super) async fn owner(request: &Request) -> Result<String> {
    let token = token(request)?;
    let mapping = format!("portal_owner_{}", hash_sanctum_token(&token));
    if let Some(owner) = cache::get::<String>(&mapping)
        .await?
        .filter(|owner| !owner.is_empty())
    {
        return Ok(owner);
    }
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let secret = config.app.key.as_deref().unwrap_or("campus-observability");
    let session_key = format!("{}{token}", portal.session_prefix);
    if let Some(session) = cache::get::<crate::portal::PortalSession>(&session_key).await? {
        let username = session.username.trim().to_ascii_lowercase();
        if !username.is_empty() {
            let secret = portal.archive.owner_key.as_deref().unwrap_or(secret);
            return Ok(format!("student_{}", fingerprint(&username, secret)));
        }
    }
    Ok(format!("session_{}", fingerprint(&token, secret)))
}

pub(super) fn fingerprint(value: &str, secret: &str) -> String {
    let mut key = [0; 64];
    let secret = secret.as_bytes();
    if secret.len() > key.len() {
        key[..32].copy_from_slice(&Sha256::digest(secret));
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }
    let inner = Sha256::new()
        .chain_update(key.map(|byte| byte ^ 0x36))
        .chain_update(value.as_bytes())
        .finalize();
    let mac = Sha256::new()
        .chain_update(key.map(|byte| byte ^ 0x5c))
        .chain_update(inner)
        .finalize();
    hex::encode(&mac[..8])
}
