use std::{collections::HashSet, time::Duration};

use jiff::{Timestamp, ToSpan};
use laravel::{cache, hash, model::create, time::Dates};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    config::portal::PortalConfig,
    models::PortalOfflineAccount,
    portal::{PortalError, PortalSessionManager},
};

use super::Result;

#[derive(Clone)]
pub struct OfflineAccess {
    config: PortalConfig,
    sessions: PortalSessionManager,
    owner_secret: String,
}

#[derive(Clone)]
pub struct DatasetAccess {
    pub(crate) token: String,
    pub(crate) owner: String,
    pub(crate) offline: bool,
}

impl DatasetAccess {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn is_offline(&self) -> bool {
        self.offline
    }
}

pub enum OfflineLogin {
    Unavailable,
    WrongPassword,
    Authenticated {
        session_token: String,
        user_info: Value,
    },
}

#[derive(Deserialize, Serialize)]
struct OfflineSession {
    owner: String,
}

impl OfflineAccess {
    pub fn new(
        config: PortalConfig,
        sessions: PortalSessionManager,
        app_key: Option<&str>,
    ) -> Self {
        let owner_secret = nonempty(config.archive.owner_key.as_deref())
            .or_else(|| nonempty(app_key))
            .unwrap_or("campus-observability")
            .to_owned();
        Self {
            config,
            sessions,
            owner_secret,
        }
    }

    pub fn owner_for_username(&self, username: &str) -> String {
        owner_key(username, &self.owner_secret)
    }

    pub(crate) fn owner_keys_for_username(&self, username: &str) -> Vec<String> {
        let app = &laravel::config().app;
        let prior_app_key =
            nonempty(self.config.archive.owner_key.as_deref()).and(app.key.as_deref());
        let mut seen = HashSet::new();
        std::iter::once(self.owner_secret.as_str())
            .chain(
                self.config
                    .archive
                    .previous_owner_keys
                    .iter()
                    .map(String::as_str),
            )
            .chain(prior_app_key)
            .chain(app.previous_keys.iter().map(String::as_str))
            .filter(|secret| !secret.is_empty())
            .map(|secret| owner_key(username, secret))
            .filter(|owner| seen.insert(owner.clone()))
            .collect()
    }

    async fn adopt_owner(&self, username: &str) -> String {
        let mut owners = self.owner_keys_for_username(username).into_iter();
        let owner = owners.next().expect("primary owner key is configured");
        for previous in owners {
            if super::rekey::move_owner(&previous, &owner).await.is_err() {
                break;
            }
        }
        owner
    }
}

fn nonempty(secret: Option<&str>) -> Option<&str> {
    secret.filter(|secret| !secret.is_empty())
}

fn owner_key(username: &str, secret: &str) -> String {
    let username = username.trim().to_ascii_lowercase();
    let secret = secret.as_bytes();
    let mut key = [0_u8; 64];
    if secret.len() > key.len() {
        key[..32].copy_from_slice(&Sha256::digest(secret));
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }
    let mut inner = Sha256::new();
    inner.update(key.map(|byte| byte ^ 0x36));
    inner.update(username);
    let mut outer = Sha256::new();
    outer.update(key.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    format!("student_{}", hex::encode(&outer.finalize()[..8]))
}

impl OfflineAccess {
    pub(crate) async fn disable_background_sync(&self, username: &str) -> laravel::Result<()> {
        if self.config.demo {
            return Ok(());
        }
        let owner = self.adopt_owner(username).await;
        if let Some(mut account) = PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::owner_hash.eq(&owner))
            .first()
            .await?
        {
            account
                .update()
                .background_sync_enabled_at(None::<Timestamp>)
                .credentials(None::<Value>)
                .credentials_rejected_at(None::<Timestamp>)
                .await?;
            cache::forget(&format!("portal_background_course_crawl_{}", account.id)).await?;
        }
        if let Some(token) = cache::get::<String>(&active_key(&owner)).await?
            && let Some(session) = self.sessions.get_session(&token).await?
            && self.owner_for_username(&session.username) == owner
        {
            self.sessions.forget_stored_credentials(&token).await?;
        }
        Ok(())
    }

    pub fn enabled(&self) -> bool {
        self.config.archive.enabled && self.config.archive.offline_login && !self.config.demo
    }

    pub(crate) fn background_configured(&self) -> bool {
        self.config.archive.enabled && self.config.background_sync.enabled && !self.config.demo
    }

    pub async fn remember_online(
        &self,
        token: &str,
        password: &str,
        opt_in: Option<bool>,
    ) -> Result<()> {
        let session = self
            .sessions
            .get_session(token)
            .await?
            .filter(|session| session.is_active && !session.is_offline)
            .ok_or(PortalError::SessionExpired)?;
        if session.is_reviewer() {
            return Ok(());
        }
        self.remember(
            &session.username,
            password,
            json!(session.user_info),
            opt_in,
        )
        .await?;
        cache::put(
            &active_key(&self.owner_for_username(&session.username)),
            token,
            Duration::from_secs(self.config.session_idle_timeout.max(1)),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn remember(
        &self,
        username: &str,
        password: &str,
        user_info: Value,
        opt_in: Option<bool>,
    ) -> Result<()> {
        if self.config.demo {
            return Ok(());
        }
        let owner = self.adopt_owner(username).await;
        let now = laravel::now().timestamp();
        let mut account = self.find(&owner).await?;
        let enabled_at = account
            .as_ref()
            .and_then(|account| account.background_sync_enabled_at);
        let opted_in = match opt_in {
            Some(enabled) => enabled && self.background_configured(),
            None => enabled_at.is_some(),
        };
        let credentials = (opted_in && self.background_configured())
            .then(|| json!({"username": username, "password": password}));
        if !self.enabled() && credentials.is_none() && account.is_none() {
            return Ok(());
        }
        let password_hash = if self.enabled() {
            hash::make(password).await?.0
        } else {
            String::new()
        };
        let enabled_at = opted_in.then_some(enabled_at.unwrap_or(now));
        if let Some(account) = account.as_mut() {
            account
                .update()
                .password_hash(password_hash)
                .credentials(credentials)
                .user_info(user_info)
                .background_sync_enabled_at(enabled_at)
                .credentials_rejected_at(None::<Timestamp>)
                .last_online_login_at(now)
                .await?;
        } else {
            create!(PortalOfflineAccount {
                owner_hash: owner,
                password_hash: password_hash,
                user_info: user_info,
                credentials: credentials,
                background_sync_enabled_at: enabled_at,
                last_online_login_at: now,
            })
            .await?;
        }
        Ok(())
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<OfflineLogin> {
        if !self.enabled() {
            return Ok(OfflineLogin::Unavailable);
        }
        let owner = self.adopt_owner(username).await;
        let Some(mut account) = self.find(&owner).await? else {
            return Ok(OfflineLogin::Unavailable);
        };
        let now = laravel::now();
        let cutoff = now
            .minus(i64::from(self.config.archive.offline_login_days.max(1)).days())
            .timestamp();
        if account.credentials_rejected_at.is_some()
            || account.last_online_login_at < cutoff
            || account.password_hash.is_empty()
        {
            return Ok(OfflineLogin::Unavailable);
        }
        if !hash::check(password, &account.password_hash).await {
            return Ok(OfflineLogin::WrongPassword);
        }
        account
            .update()
            .last_offline_login_at(now.timestamp())
            .await?;
        let token = hex::encode(rand::random::<[u8; 32]>());
        cache::put(
            &offline_key(&token),
            OfflineSession { owner },
            Duration::from_secs(self.config.session_idle_timeout.max(1)),
        )
        .await?;
        Ok(OfflineLogin::Authenticated {
            session_token: token,
            user_info: account
                .user_info
                .map_or_else(|| json!([]), |value| value.into_inner()),
        })
    }

    pub(crate) async fn offline_session_owner(&self, token: &str) -> Result<Option<String>> {
        if !self.enabled() {
            return Ok(None);
        }
        let Some(session) = cache::get::<OfflineSession>(&offline_key(token)).await? else {
            return Ok(None);
        };
        Ok(self.find(&session.owner).await?.map(|_| session.owner))
    }

    pub async fn access(&self, token: &str) -> Result<DatasetAccess> {
        if let Some(session) = cache::get::<OfflineSession>(&offline_key(token)).await? {
            if !self.enabled() {
                return Err(PortalError::SessionExpired.into());
            }
            return Ok(DatasetAccess {
                token: token.to_owned(),
                owner: session.owner,
                offline: true,
            });
        }
        let session = self
            .sessions
            .get_session(token)
            .await?
            .ok_or(PortalError::SessionExpired)?;
        if !self.sessions.validate_session(token).await? {
            return Err(PortalError::SessionExpired.into());
        }
        Ok(DatasetAccess {
            token: token.to_owned(),
            owner: self.adopt_owner(&session.username).await,
            offline: session.is_offline,
        })
    }

    pub async fn end_offline_session(&self, token: &str) -> Result<()> {
        cache::forget(&offline_key(token)).await?;
        Ok(())
    }

    pub async fn find(&self, owner: &str) -> Result<Option<PortalOfflineAccount>> {
        Ok(PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::owner_hash.eq(owner))
            .first()
            .await?)
    }

    pub(crate) async fn active_online(&self, owner: &str) -> Result<Option<DatasetAccess>> {
        let Some(token) = cache::get::<String>(&active_key(owner)).await? else {
            return Ok(None);
        };
        match self.access(&token).await {
            Ok(access) if !access.offline && access.owner == owner => Ok(Some(access)),
            Ok(_) | Err(super::SnapshotError::Portal(PortalError::SessionExpired)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn offline_key(token: &str) -> String {
    format!("rust_portal_offline_{}", hex::encode(Sha256::digest(token)))
}

fn active_key(owner: &str) -> String {
    format!("rust_portal_active_{owner}")
}
