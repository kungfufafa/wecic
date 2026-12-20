use std::time::Duration;

use cookie::Cookie;
use cookie::time::OffsetDateTime;
use jiff::Timestamp;
use laravel::config::Env;
use laravel::db::{self, col};
use laravel::redis::client as redis;
use laravel::{Result, cache, crypt};
use serde_json::{Map, Value, json};
use url::Url;

use crate::config::portal::PortalConfig;
use crate::portal::PortalSession;

#[derive(Clone)]
pub(crate) struct PhpCampusCache {
    cache_prefix: String,
    redis_prefix: String,
    session_prefix: String,
    backend: Backend,
}

#[derive(Clone)]
enum Backend {
    Database,
    Redis(Option<String>),
}

impl PhpCampusCache {
    pub(crate) fn from_env(env: &Env) -> Self {
        Self {
            cache_prefix: env
                .get("PORTAL_PHP_CACHE_PREFIX")
                .unwrap_or_else(|| "laravel-cache-".into()),
            redis_prefix: env
                .get("PORTAL_PHP_REDIS_PREFIX")
                .unwrap_or_else(|| "laravel-database-".into()),
            session_prefix: env
                .get("PORTAL_PHP_CAMPUS_SESSION_PREFIX")
                .unwrap_or_else(|| "cic_session_".into()),
            backend: if env.get::<String>("PORTAL_PHP_CACHE_STORE").as_deref() == Some("redis") {
                Backend::Redis(env.get("PORTAL_PHP_REDIS_CACHE_URL"))
            } else {
                Backend::Database
            },
        }
    }

    async fn read(&self, token: &str) -> Result<Option<String>> {
        let key = format!("{}{}{token}", self.cache_prefix, self.session_prefix);
        match &self.backend {
            Backend::Database => Ok(db::table("cache")
                .select(["value"])
                .filter(col("key").eq(key))
                .filter(col("expiration").gt(laravel::now().timestamp().as_second()))
                .first::<(String,)>()
                .await?
                .map(|(value,)| value)),
            Backend::Redis(url) => {
                let url = url.as_deref().ok_or_else(|| {
                    laravel::abort_with(503, "PHP Redis cache URL is not configured")
                })?;
                let key = format!("{}{key}", self.redis_prefix);
                let read = async {
                    let mut connection = redis::Client::open(url)?
                        .get_multiplexed_async_connection()
                        .await?;
                    redis::cmd("GET")
                        .arg(key)
                        .query_async::<Option<String>>(&mut connection)
                        .await
                };
                tokio::time::timeout(Duration::from_secs(3), read)
                    .await
                    .map_err(|_| laravel::abort(503))?
                    .map_err(|_| laravel::abort(503))
            }
        }
    }

    async fn session(&self, token: &str) -> Result<Option<Value>> {
        if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let Some(raw) = self.read(token).await? else {
            return Ok(None);
        };
        let mut input = raw.as_str();
        Ok(super::session::php_value(&mut input, 0)
            .filter(|source| input.is_empty() && source["token"].as_str() == Some(token)))
    }

    pub(crate) async fn username(&self, token: &str) -> Result<Option<String>> {
        Ok(self
            .session(token)
            .await?
            .and_then(|source| source["username"].as_str().map(str::to_owned)))
    }
}

pub(super) async fn hydrate(token: &str, session_id: &str) -> Result<()> {
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let key = format!("{}{token}", portal.session_prefix);
    if cache::has(&key).await? {
        return Ok(());
    }
    let Some(source) = config.section::<PhpCampusCache>().session(token).await? else {
        return Ok(());
    };
    let now = laravel::now().timestamp();
    let timestamp = |key: &str| source[key].as_str()?.parse::<Timestamp>().ok();
    let (Some(expires), Some(login), Some(activity), Some(username)) = (
        timestamp("expires_at"),
        timestamp("login_time"),
        timestamp("last_activity"),
        source["username"].as_str(),
    ) else {
        return Ok(());
    };
    if expires <= now || username.is_empty() || source["is_active"].as_bool() != Some(true) {
        return Ok(());
    }
    let user_info: Map<_, _> = source["user_info"]
        .as_object()
        .into_iter()
        .flat_map(|info| info.iter())
        .filter_map(|(key, value)| match value {
            Value::String(_) => Some((key.clone(), value.clone())),
            Value::Number(_) | Value::Bool(_) => {
                Some((key.clone(), Value::String(value.to_string())))
            }
            _ => None,
        })
        .collect();
    let cookies = sealed_cookies(&source["cookies"], &portal.base_url)?;
    let campus: PortalSession = serde_json::from_value(json!({
        "username": username, "user_info": user_info, "login_time": login, "last_activity": activity,
        "expires_at": expires, "upstream_checked_at": timestamp("upstream_checked_at").unwrap_or(activity),
        "is_active": true, "is_offline": source["offline"].as_bool().unwrap_or(false),
        "encrypted_cookies": cookies, "encrypted_credentials": null, "upstream_revision": 0,
        "laravel_session_id": session_id,
    }))?;
    cache::add(&key, campus, expires.duration_since(now)).await?;
    Ok(())
}

fn sealed_cookies(value: &Value, base: &str) -> Result<Option<String>> {
    let cookies = match value {
        Value::String(payload) => crypt::decrypt_string(payload)
            .ok()
            .and_then(|plain| serde_json::from_str(&plain).ok()),
        Value::Object(cookies) => Some(cookies.values().cloned().collect::<Vec<Value>>()),
        _ => None,
    };
    let Some(cookies) = cookies.filter(|cookies| !cookies.is_empty()) else {
        return Ok(None);
    };
    let base = Url::parse(base).map_err(|_| laravel::abort(500))?;
    let mut store = cookie_store::CookieStore::default();
    store.store_response_cookies(
        cookies.into_iter().filter_map(|item| {
            let name = item["Name"].as_str()?.to_owned();
            let value = item["Value"].as_str()?.to_owned();
            let mut cookie = Cookie::build((name, value));
            if let Some(domain) = item["Domain"].as_str() {
                cookie = cookie.domain(domain.to_owned());
            }
            if let Some(path) = item["Path"].as_str() {
                cookie = cookie.path(path.to_owned());
            }
            if let Some(expires) = item["Expires"]
                .as_i64()
                .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok())
            {
                cookie = cookie.expires(expires);
            }
            Some(
                cookie
                    .secure(item["Secure"].as_bool().unwrap_or(false))
                    .http_only(item["HttpOnly"].as_bool().unwrap_or(false))
                    .build(),
            )
        }),
        &base,
    );
    let mut bytes = Vec::new();
    cookie_store::serde::json::save_incl_expired_and_nonpersistent(&store, &mut bytes)
        .map_err(|_| laravel::abort(500))?;
    let snapshot = String::from_utf8(bytes).map_err(|_| laravel::abort(500))?;
    Ok(Some(crypt::encrypt_string(&snapshot)?))
}
