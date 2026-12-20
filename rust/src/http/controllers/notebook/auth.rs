use std::time::Duration;

use jiff::{Timestamp, ToSpan};
use laravel::http::Request;
use laravel::session::{Identity, SessionStore, Write};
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

#[derive(Clone, Copy)]
pub(crate) struct MobileSessions;

fn mobile_key(id: &str) -> String {
    format!("portal-mobile-session:{id}")
}

impl SessionStore for MobileSessions {
    async fn read(&self, id: &str, _lifetime: Duration) -> Result<Option<String>> {
        cache::get(&mobile_key(id)).await
    }

    async fn write(
        &self,
        id: &str,
        payload: String,
        lifetime: Duration,
        _identity: &Identity,
        write: Write,
    ) -> Result<()> {
        let key = mobile_key(id);
        cache::lock(&format!("{key}:write"), 5.seconds())?
            .block(5.seconds())
            .get(|| async {
                if write == Write::New || cache::has(&key).await? {
                    cache::put(
                        &key,
                        payload,
                        jiff::SignedDuration::try_from(lifetime)
                            .unwrap_or(jiff::SignedDuration::MAX),
                    )
                    .await?;
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn destroy(&self, id: &str) -> Result<()> {
        let key = mobile_key(id);
        cache::lock(&format!("{key}:write"), 5.seconds())?
            .block(5.seconds())
            .get(|| async {
                cache::forget(&key).await?;
                Ok(())
            })
            .await?;
        Ok(())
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
