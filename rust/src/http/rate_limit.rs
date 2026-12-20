use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use laravel::http::{HeaderValue, Json, Middleware, Next, Request, Response, StatusCode, header};
use laravel::{Result, cache};
use serde_json::{Map, Value};

use super::errors::status_message;
use super::middleware::{PortalSession, error_envelope};
use crate::auth::sanctum::hash_sanctum_token;
use crate::config::portal::PortalSecurityConfig;

pub const FAILED_LOGIN_ATTRIBUTE: &str = "portal_login_failed";

#[derive(Clone, Default)]
struct FailedLogin(Arc<AtomicBool>);

pub fn mark_failed_login(request: &Request) {
    if let Some(failed) = request.extension::<FailedLogin>() {
        failed.0.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug)]
pub enum PortalRateLimiter {
    Login,
    Read,
    ChannelAuth,
    Action,
    NotebookAi,
    NotebookSources,
}

impl PortalRateLimiter {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Login => "portal-login",
            Self::Read => "portal-read",
            Self::ChannelAuth => "portal-channel-auth",
            Self::Action => "portal-action",
            Self::NotebookAi => "notebook-ai",
            Self::NotebookSources => "notebook-sources",
        }
    }

    fn bucket(self, key: String, max: u32, seconds: u64, message: Option<&'static str>) -> Bucket {
        Bucket {
            key: format!("{}:{}", self.name(), hash_sanctum_token(&key)),
            max,
            seconds: seconds.max(1),
            message,
        }
    }
}

fn whole_minutes(seconds: u64) -> u64 {
    seconds.div_ceil(60).saturating_mul(60)
}

fn username_string(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".into(),
        Value::String(value) => value.to_owned(),
        Value::Number(value) => value.to_string(),
        Value::Array(_) | Value::Object(_) => "Array".into(),
    }
}

impl Middleware for PortalRateLimiter {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let config = laravel::config();
        let security: &PortalSecurityConfig = &config
            .section::<crate::config::portal::PortalConfig>()
            .security;
        let ip = request.ip().to_string();
        let method = request.method().clone();
        let token_or_ip = || {
            PortalSession::of(&request)
                .and_then(|session| session.get::<Value>("campus_session_token"))
                .map_or_else(|| ip.clone(), |value| username_string(&value))
        };

        if matches!(self, Self::Login) {
            request.load_input().await?;
            let input: Map<String, Value> = request.parse()?;
            let query = laravel::axum::extract::Query::<std::collections::HashMap<String, String>>::try_from_uri(request.uri())
                .ok().and_then(|query_values| query_values.0.get("username").cloned());
            let username = input
                .get("username")
                .map(username_string)
                .or(query)
                .unwrap_or_else(|| "anonymous".into())
                .to_ascii_lowercase();
            let seconds = whole_minutes(security.login_rate_limit_decay);
            let account = self.bucket(
                format!("{ip}|{username}"), security.login_rate_limit_attempts, seconds,
                Some("Terlalu banyak percobaan login untuk akun ini. Coba lagi dalam beberapa menit."),
            );
            let failures = self.bucket(
                format!("failed-logins|{ip}"),
                security.login_failure_attempts_per_ip,
                seconds,
                Some(
                    "Terlalu banyak login gagal dari jaringan ini. Coba lagi dalam beberapa menit.",
                ),
            );
            let account_count = account.hit().await?;
            if account_count > i64::from(account.max) {
                return account.reject(&method).await;
            }
            let failure_count: i64 = cache::get(&failures.key).await?.unwrap_or_default();
            if failure_count >= i64::from(failures.max) {
                return failures.reject(&method).await;
            }
            let failed = FailedLogin::default();
            request.extensions_mut().insert(failed.clone());
            let mut response = next.run(request).await;
            if response.status() == 401 || failed.0.load(Ordering::Relaxed) {
                failures.hit().await?;
            }
            account.add_quota(&mut response, account_count);
            return Ok(response);
        }

        let key = token_or_ip();
        let bucket = match self {
            Self::Read => self.bucket(key, security.read_rate_limit_attempts, 60, None),
            Self::ChannelAuth => self.bucket(
                format!("channel-auth|{key}"),
                security.channel_auth_rate_limit_attempts,
                60,
                None,
            ),
            Self::Action => self.bucket(
                key,
                security.action_rate_limit_attempts,
                whole_minutes(security.action_rate_limit_decay),
                None,
            ),
            Self::NotebookAi => self.bucket(key, 6, 60, None),
            Self::NotebookSources => self.bucket(key, 20, 60, None),
            Self::Login => unreachable!(),
        };
        let count = bucket.hit().await?;
        if count > i64::from(bucket.max) {
            return bucket.reject(&method).await;
        }
        let mut response = next.run(request).await;
        bucket.add_quota(&mut response, count);
        Ok(response)
    }
}

struct Bucket {
    key: String,
    max: u32,
    seconds: u64,
    message: Option<&'static str>,
}

impl Bucket {
    fn timer_key(&self) -> String {
        format!("{}:timer", self.key)
    }

    async fn hit(&self) -> Result<i64> {
        let ttl = Duration::from_secs(self.seconds);
        let deadline = laravel::now()
            .timestamp()
            .as_second()
            .saturating_add(self.seconds.try_into().unwrap_or(i64::MAX));
        cache::add(&self.timer_key(), deadline, ttl).await?;
        cache::increment_or_add(&self.key, 1, ttl).await
    }

    fn add_quota(&self, response: &mut Response, count: i64) {
        let remaining = i64::from(self.max).saturating_sub(count).max(0);
        response
            .headers_mut()
            .insert("x-ratelimit-limit", HeaderValue::from(self.max));
        response
            .headers_mut()
            .insert("x-ratelimit-remaining", HeaderValue::from(remaining));
    }

    async fn reject(&self, method: &laravel::http::Method) -> Result<Response> {
        let now = laravel::now().timestamp().as_second();
        let deadline: i64 = cache::get(&self.timer_key()).await?.unwrap_or(now);
        let retry = deadline.saturating_sub(now).max(0).to_string();
        let body = self.message.map_or_else(
            || serde_json::json!({
                "status": "error",
                "message": status_message(StatusCode::TOO_MANY_REQUESTS, method, true, Some(&retry)),
            }),
            |message| error_envelope(message, false),
        );
        let mut response = Response::new(Json(body))
            .with_status(429)
            .with_header(header::RETRY_AFTER, retry)
            .with_header("x-ratelimit-reset", deadline.to_string());
        self.add_quota(&mut response, i64::from(self.max));
        Ok(response)
    }
}
