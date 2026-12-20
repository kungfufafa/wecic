use super::cookies::{PhpCookies, PortalCookies};
use super::{Credentials, PortalClient, PortalConnection, PortalError, php_cache, reviewer};
use crate::demo::Mode;
use jiff::{SignedDuration, Timestamp, ToSpan};
use laravel::{cache, crypt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

const LOCK_SECONDS: i64 = 5;
const ENDED_RETENTION: i64 = 60;

#[derive(Clone)]
pub struct PortalSessionManager {
    client: PortalClient,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PortalSession {
    pub username: String,
    pub user_info: BTreeMap<String, String>,
    pub login_time: Timestamp,
    pub last_activity: Timestamp,
    pub expires_at: Timestamp,
    pub upstream_checked_at: Timestamp,
    pub is_active: bool,
    pub is_offline: bool,
    encrypted_cookies: Option<String>,
    encrypted_credentials: Option<String>,
    upstream_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sandbox: Option<Mode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub laravel_session_id: Option<String>,
    #[serde(skip)]
    php_cookies: Option<PhpCookies>,
}

impl PortalSession {
    fn cookies(&self) -> Option<PortalCookies> {
        if let Some(cookies) = &self.php_cookies {
            return cookies.open();
        }
        self.encrypted_cookies
            .as_deref()
            .and_then(|value| crypt::decrypt_string(value).ok())
            .and_then(|snapshot| PortalCookies::restore(&snapshot).ok())
    }

    pub(crate) fn is_reviewer(&self) -> bool {
        self.username == reviewer::SESSION_USERNAME
            && self.cookies().is_some_and(|cookies| cookies.is_reviewer())
    }
}

#[derive(Deserialize)]
struct PhpSession {
    token: String,
    username: String,
    user_info: Value,
    login_time: Timestamp,
    last_activity: Timestamp,
    expires_at: Timestamp,
    upstream_checked_at: Option<Timestamp>,
    is_active: bool,
    #[serde(default)]
    offline: bool,
    cookies: PhpCookies,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepAliveOutcome {
    Alive,
    Relogged,
    Expired,
    Idle,
    Inactive,
    Missing,
    Offline,
}

impl PortalSessionManager {
    pub fn new(client: PortalClient) -> Self {
        Self { client }
    }

    pub fn keep_alive_delay(&self) -> Duration {
        Duration::from_secs(
            self.client
                .config
                .session_refresh_interval
                .saturating_sub(60)
                .max(60),
        )
    }

    pub async fn create_session(
        &self,
        username: &str,
        password: &str,
        may_keep_password: bool,
    ) -> Result<(String, PortalSession), PortalError> {
        let login = self.client.login(username, password).await?;
        let now = Timestamp::now();
        let reviewer = login.connection.reviewer;
        let encrypted_credentials =
            if !reviewer && self.client.config.auto_relogin && may_keep_password {
                Some(
                    Credentials {
                        username: username.to_owned(),
                        password: password.to_owned(),
                        created_at: now.to_string(),
                    }
                    .encrypt()?,
                )
            } else {
                None
            };
        let session = PortalSession {
            username: if reviewer {
                reviewer::SESSION_USERNAME
            } else {
                username
            }
            .to_owned(),
            user_info: login.user_info,
            login_time: now,
            last_activity: now,
            expires_at: self.expires_at(now),
            upstream_checked_at: now,
            is_active: true,
            is_offline: false,
            encrypted_cookies: Some(seal_cookies(&login.connection)?),
            encrypted_credentials,
            upstream_revision: 0,
            sandbox: None,
            laravel_session_id: None,
            php_cookies: None,
        };
        self.store_new_session(session).await
    }

    pub(crate) async fn create_sandbox_session(
        &self,
        mode: Mode,
        laravel_session_id: String,
    ) -> Result<(String, PortalSession), PortalError> {
        let now = Timestamp::now();
        let (username, user_info) = mode.identity();
        self.store_new_session(PortalSession {
            username: username.to_owned(),
            user_info,
            login_time: now,
            last_activity: now,
            expires_at: self.expires_at(now),
            upstream_checked_at: now,
            is_active: true,
            is_offline: false,
            encrypted_cookies: None,
            encrypted_credentials: None,
            upstream_revision: 0,
            sandbox: Some(mode),
            laravel_session_id: Some(laravel_session_id),
            php_cookies: None,
        })
        .await
    }

    async fn store_new_session(
        &self,
        session: PortalSession,
    ) -> Result<(String, PortalSession), PortalError> {
        let token = hex::encode(rand::random::<[u8; 32]>());
        cache::put(&self.key(&token), &session, self.session_ttl())
            .await
            .map_err(|_| PortalError::SessionStorage)?;
        Ok((token, session))
    }

    pub async fn get_session(&self, token: &str) -> Result<Option<PortalSession>, PortalError> {
        if self.php_logged_out(token).await? {
            return Ok(None);
        }
        let native = cache::get(&self.key(token))
            .await
            .map_err(|_| PortalError::SessionStorage)?;
        match native {
            Some(session) => Ok(Some(session)),
            None => self.get_php_session(token).await,
        }
    }

    async fn get_php_session(&self, token: &str) -> Result<Option<PortalSession>, PortalError> {
        let Some(php) = &self.client.config.cache.php else {
            return Ok(None);
        };
        if !is_php_token(token) {
            return Ok(None);
        }
        let key = format!(
            "{}{token}",
            php.session_prefix
                .as_deref()
                .unwrap_or(&self.client.config.session_prefix)
        );
        let stored = php_cache::read(&self.client.config, &key).await?;
        Ok(stored
            .and_then(|value| serde_json::from_value::<PhpSession>(value).ok())
            .filter(|session| session.token == token && !session.username.is_empty())
            .map(Into::into))
    }

    pub async fn validate_session(&self, token: &str) -> Result<bool, PortalError> {
        self.touch(token, false).await
    }

    pub async fn forget_stored_credentials(&self, token: &str) -> Result<(), PortalError> {
        self.mutate(token, |stored| {
            let Some(session) = stored else {
                return ((), false);
            };
            let changed = session.encrypted_credentials.take().is_some();
            ((), changed)
        })
        .await
    }

    pub async fn connection(&self, token: &str) -> Result<Option<PortalConnection>, PortalError> {
        let Some(session) = self.get_session(token).await? else {
            return Ok(None);
        };
        if stale_state(&session, Timestamp::now()).is_some() {
            return Ok(None);
        }
        if let Some(mode) = session.sandbox {
            return self.client.sandbox_connection(mode).map(Some);
        }
        Ok(self
            .open_connection(&session)?
            .filter(|connection| !connection.cookies.values().is_empty()))
    }

    pub async fn keep_alive(&self, token: &str) -> Result<KeepAliveOutcome, PortalError> {
        let Some(session) = self.get_session(token).await? else {
            return Ok(KeepAliveOutcome::Missing);
        };
        if let Some(state) = stale_state(&session, Timestamp::now()) {
            return if state == KeepAliveOutcome::Idle && session.php_cookies.is_none() {
                self.finish_ping(token, &session, Ping::Expired).await
            } else {
                Ok(state)
            };
        }
        if let Some(connection) = self.open_connection(&session)?
            && !connection.cookies.values().is_empty()
            && self.client.is_session_alive(&connection).await?
        {
            return if session.php_cookies.is_some() {
                Ok(KeepAliveOutcome::Alive)
            } else {
                self.finish_ping(token, &session, Ping::Alive(seal_cookies(&connection)?))
                    .await
            };
        }
        if session.php_cookies.is_some() {
            return Ok(KeepAliveOutcome::Expired);
        }

        let credentials = session
            .encrypted_credentials
            .as_deref()
            .filter(|_| self.client.config.auto_relogin)
            .and_then(|encrypted| Credentials::decrypt(encrypted).ok())
            .filter(|credentials| !credentials.password.is_empty());
        if let Some(credentials) = credentials {
            match self
                .client
                .login(&credentials.username, &credentials.password)
                .await
            {
                Ok(login) => {
                    let cookies = seal_cookies(&login.connection)?;
                    return self
                        .finish_ping(token, &session, Ping::Relogged(cookies, login.user_info))
                        .await;
                }
                Err(PortalError::Connection) => return Err(PortalError::Connection),
                Err(_) => {}
            }
        }
        self.finish_ping(token, &session, Ping::Expired).await
    }

    pub async fn refresh_session(&self, token: &str) -> Result<KeepAliveOutcome, PortalError> {
        let outcome = self.keep_alive(token).await?;
        if matches!(
            outcome,
            KeepAliveOutcome::Alive | KeepAliveOutcome::Relogged
        ) && self.touch(token, true).await?
        {
            Ok(outcome)
        } else {
            Err(PortalError::SessionExpired)
        }
    }

    pub async fn destroy_session(&self, token: &str) -> Result<bool, PortalError> {
        self.remove_session(token, true).await
    }

    pub(crate) async fn destroy_session_locally(&self, token: &str) -> Result<bool, PortalError> {
        self.remove_session(token, false).await
    }

    async fn remove_session(&self, token: &str, logout: bool) -> Result<bool, PortalError> {
        let key = self.key(token);
        let lock = cache::lock(&format!("{key}:lock"), LOCK_SECONDS.seconds())
            .map_err(|_| PortalError::SessionStorage)?;
        let stored = lock
            .block(LOCK_SECONDS.seconds())
            .get(|| async {
                let session: Option<PortalSession> = cache::get(&key).await?;
                if session.is_some() {
                    cache::forget(&key).await?;
                }
                Ok(session)
            })
            .await
            .map_err(|_| PortalError::SessionStorage)?;
        let session = match stored {
            Some(session) => session,
            None if self.php_logged_out(token).await? => return Ok(false),
            None => match self.get_php_session(token).await? {
                Some(session) => session,
                None => return Ok(false),
            },
        };
        if self.client.config.cache.php.is_some() && is_php_token(token) {
            cache::put(&self.php_logout_key(token), &true, self.session_ttl())
                .await
                .map_err(|_| PortalError::SessionStorage)?;
        }
        if logout
            && session.is_active
            && !session.is_offline
            && let Ok(Some(connection)) = self.open_connection(&session)
        {
            self.client.logout(&connection).await;
        }
        Ok(true)
    }

    async fn touch(&self, token: &str, force: bool) -> Result<bool, PortalError> {
        if self.php_logged_out(token).await? {
            return Ok(false);
        }
        let native = self
            .mutate(token, |stored| {
                let Some(session) = stored else {
                    return (None, false);
                };
                let now = Timestamp::now();
                if !session.is_active {
                    return (Some(false), false);
                }
                if session.expires_at <= now {
                    end(session);
                    return (Some(false), true);
                }
                if !force
                    && after(
                        session.last_activity,
                        self.client.config.session_activity_touch_interval,
                    ) > now
                {
                    return (Some(true), false);
                }
                session.last_activity = now;
                session.expires_at = self.expires_at(now);
                (Some(true), true)
            })
            .await?;
        match native {
            Some(valid) => Ok(valid),
            None => Ok(self
                .get_php_session(token)
                .await?
                .is_some_and(|session| session.is_active && session.expires_at > Timestamp::now())),
        }
    }

    async fn finish_ping(
        &self,
        token: &str,
        previous: &PortalSession,
        ping: Ping,
    ) -> Result<KeepAliveOutcome, PortalError> {
        self.mutate(token, |stored| {
            let Some(session) = stored else {
                return (KeepAliveOutcome::Missing, false);
            };
            let now = Timestamp::now();
            if let Some(outcome) = stale_state(session, now) {
                return if outcome == KeepAliveOutcome::Idle {
                    end(session);
                    (outcome, true)
                } else {
                    (outcome, false)
                };
            }
            if session.upstream_revision != previous.upstream_revision {
                return (KeepAliveOutcome::Alive, false);
            }
            match ping {
                Ping::Alive(cookies) => {
                    session.encrypted_cookies = Some(cookies);
                    session.upstream_checked_at = now;
                    session.upstream_revision += 1;
                    (KeepAliveOutcome::Alive, true)
                }
                Ping::Relogged(cookies, user_info)
                    if session.encrypted_credentials == previous.encrypted_credentials =>
                {
                    session.encrypted_cookies = Some(cookies);
                    session.user_info = user_info;
                    session.login_time = now;
                    session.upstream_checked_at = now;
                    session.upstream_revision += 1;
                    (KeepAliveOutcome::Relogged, true)
                }
                Ping::Relogged(..) | Ping::Expired => {
                    end(session);
                    (KeepAliveOutcome::Expired, true)
                }
            }
        })
        .await
    }

    async fn mutate<T>(
        &self,
        token: &str,
        apply: impl FnOnce(Option<&mut PortalSession>) -> (T, bool),
    ) -> Result<T, PortalError> {
        let key = self.key(token);
        let lock = cache::lock(&format!("{key}:lock"), LOCK_SECONDS.seconds())
            .map_err(|_| PortalError::SessionStorage)?;
        lock.block(LOCK_SECONDS.seconds())
            .get(|| async {
                let mut session: Option<PortalSession> = cache::get(&key).await?;
                let (result, changed) = apply(session.as_mut());
                if changed && let Some(session) = session {
                    let ttl = if session.is_active {
                        self.session_ttl()
                    } else {
                        SignedDuration::from_secs(ENDED_RETENTION)
                    };
                    cache::put(&key, session, ttl).await?;
                }
                Ok(result)
            })
            .await
            .map_err(|_| PortalError::SessionStorage)
    }

    fn key(&self, token: &str) -> String {
        format!("{}{token}", self.client.config.session_prefix)
    }

    fn php_logout_key(&self, token: &str) -> String {
        format!("{}:php-logout", self.key(token))
    }

    async fn php_logged_out(&self, token: &str) -> Result<bool, PortalError> {
        if self.client.config.cache.php.is_none() || !is_php_token(token) {
            return Ok(false);
        }
        cache::get::<bool>(&self.php_logout_key(token))
            .await
            .map(|marker| marker.unwrap_or(false))
            .map_err(|_| PortalError::SessionStorage)
    }

    fn session_ttl(&self) -> SignedDuration {
        config_duration(
            self.client
                .config
                .session_idle_timeout
                .saturating_add(self.client.config.session_refresh_interval),
        )
    }

    fn expires_at(&self, now: Timestamp) -> Timestamp {
        after(now, self.client.config.session_idle_timeout)
    }

    fn open_connection(
        &self,
        session: &PortalSession,
    ) -> Result<Option<PortalConnection>, PortalError> {
        session
            .cookies()
            .map(|cookies| self.client.connect(cookies))
            .transpose()
    }
}

impl From<PhpSession> for PortalSession {
    fn from(session: PhpSession) -> Self {
        let user_info = session
            .user_info
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect();
        Self {
            username: session.username,
            user_info,
            login_time: session.login_time,
            last_activity: session.last_activity,
            expires_at: session.expires_at,
            upstream_checked_at: session.upstream_checked_at.unwrap_or(session.login_time),
            is_active: session.is_active,
            is_offline: session.offline,
            encrypted_cookies: None,
            encrypted_credentials: None,
            upstream_revision: 0,
            sandbox: None,
            laravel_session_id: None,
            php_cookies: Some(session.cookies),
        }
    }
}

fn is_php_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

enum Ping {
    Alive(String),
    Relogged(String, BTreeMap<String, String>),
    Expired,
}

fn stale_state(session: &PortalSession, now: Timestamp) -> Option<KeepAliveOutcome> {
    if !session.is_active {
        Some(KeepAliveOutcome::Inactive)
    } else if session.expires_at <= now {
        Some(KeepAliveOutcome::Idle)
    } else if session.is_offline {
        Some(KeepAliveOutcome::Offline)
    } else {
        None
    }
}

fn end(session: &mut PortalSession) {
    session.is_active = false;
    session.encrypted_cookies = None;
    session.encrypted_credentials = None;
}

fn seal_cookies(connection: &PortalConnection) -> Result<String, PortalError> {
    crypt::encrypt_string(&connection.cookies.snapshot()?).map_err(|_| PortalError::SessionStorage)
}

fn config_duration(value: u64) -> SignedDuration {
    SignedDuration::from_secs(i64::try_from(value).unwrap_or(i64::MAX))
}

fn after(moment: Timestamp, seconds: u64) -> Timestamp {
    moment
        .checked_add(config_duration(seconds))
        .unwrap_or(Timestamp::MAX)
}
