use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use laravel::Result;
use laravel::cookie::EncryptCookies;
use laravel::db::{self, col};
use laravel::http::{IntoMiddleware, Middleware, MiddlewareGroup, Next, Request, Response, header};
use laravel::session::{Identity, Session, SessionStore, StartSession, Write};
use laravel::time::ToSpan;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::auth::sanctum::{MobileSession, MobileTokenStore, SanctumGuard, bearer_token};

#[derive(Clone, Copy)]
pub(crate) struct MobileSessionCache;

impl MobileSessionCache {
    fn key(id: &str) -> String {
        format!("portal-mobile-session:{id}")
    }
}

impl SessionStore for MobileSessionCache {
    async fn read(&self, id: &str, _: Duration) -> Result<Option<String>> {
        laravel::cache::get(&Self::key(id)).await
    }

    async fn write(
        &self,
        id: &str,
        payload: String,
        lifetime: Duration,
        _: &Identity,
        write: Write,
    ) -> Result<()> {
        let key = Self::key(id);
        laravel::cache::lock(&format!("{key}:lock"), 5.seconds())?
            .block(5.seconds())
            .get(|| async {
                if write == Write::New || laravel::cache::get::<String>(&key).await?.is_some() {
                    laravel::cache::put(&key, payload, lifetime).await?;
                }
                Ok(())
            })
            .await
    }

    async fn destroy(&self, id: &str) -> Result<()> {
        let key = Self::key(id);
        laravel::cache::lock(&format!("{key}:lock"), 5.seconds())?
            .block(5.seconds())
            .get(|| async {
                laravel::cache::forget(&key).await?;
                Ok(())
            })
            .await
    }
}

pub(crate) async fn php_session(
    id: &str,
    lifetime: Duration,
) -> Result<Option<Map<String, Value>>> {
    if id.len() != 40 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Ok(None);
    }
    let cutoff = laravel::now()
        .timestamp()
        .as_second()
        .saturating_sub(i64::try_from(lifetime.as_secs()).unwrap_or(i64::MAX));
    let Some((payload,)) = db::table("sessions")
        .select(["payload"])
        .filter(col("id").eq(id))
        .filter(col("last_activity").ge(cutoff))
        .first::<(String,)>()
        .await?
    else {
        return Ok(None);
    };
    let session = STANDARD
        .decode(payload)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok());
    Ok(session.as_deref().and_then(|payload| {
        let payload =
            laravel::crypt::decrypt_string(payload).unwrap_or_else(|_| payload.to_owned());
        serde_json::from_str(&payload).ok().or_else(|| {
            let mut input = payload.as_str();
            let parsed = php_value(&mut input, 0)?;
            if !input.is_empty() {
                return None;
            }
            parsed.as_object().cloned()
        })
    }))
}

pub(super) fn php_value(input: &mut &str, depth: u8) -> Option<Value> {
    if depth >= 16 {
        return None;
    }
    if let Some(rest) = input.strip_prefix("N;") {
        *input = rest;
        return Some(Value::Null);
    }
    let (kind, rest) = input.split_once(':')?;
    *input = rest;
    match kind {
        "s" => {
            let (length, rest) = input.split_once(":\"")?;
            let length = length.parse::<usize>().ok()?;
            let value = rest.get(..length)?;
            *input = rest.get(length..)?.strip_prefix("\";")?;
            Some(Value::String(value.into()))
        }
        "a" => {
            let (length, rest) = input.split_once(":{")?;
            let length = length.parse::<usize>().ok()?;
            *input = rest;
            let mut values = Map::new();
            for _ in 0..length {
                let key = match php_value(input, depth + 1)? {
                    Value::String(key) => key,
                    Value::Number(key) => key.to_string(),
                    _ => return None,
                };
                values.insert(key, php_value(input, depth + 1)?);
            }
            *input = input.strip_prefix('}')?;
            Some(Value::Object(values))
        }
        "b" | "i" | "d" => {
            let (value, rest) = input.split_once(';')?;
            *input = rest;
            match (kind, value) {
                ("b", "0") => Some(Value::Bool(false)),
                ("b", "1") => Some(Value::Bool(true)),
                ("i", value) => value.parse::<i64>().ok().map(Value::from),
                ("d", value) => value.parse::<f64>().ok().map(Value::from),
                _ => None,
            }
        }
        _ => None,
    }
}

#[derive(Clone)]
pub struct PortalSession(SessionKind);

#[derive(Clone)]
enum SessionKind {
    Cookie(Session),
    Bearer(Arc<Mutex<TokenSession>>),
}

struct TokenSession {
    id: String,
    attributes: Map<String, Value>,
    write: Write,
    replaced: Option<String>,
}

impl PortalSession {
    pub fn of(request: &Request) -> Option<Self> {
        request.extension::<Self>().cloned().or_else(|| {
            request
                .extension::<Session>()
                .cloned()
                .map(|session| Self(SessionKind::Cookie(session)))
        })
    }

    pub fn id(&self) -> String {
        match &self.0 {
            SessionKind::Cookie(session) => session.id(),
            SessionKind::Bearer(session) => session.lock().unwrap().id.clone(),
        }
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match &self.0 {
            SessionKind::Cookie(session) => session.get(key),
            SessionKind::Bearer(session) => {
                serde_json::from_value(session.lock().unwrap().attributes.get(key)?.clone()).ok()
            }
        }
    }

    pub fn put(&self, key: &str, value: impl Serialize) -> Result<()> {
        match &self.0 {
            SessionKind::Cookie(session) => session.put(key, value),
            SessionKind::Bearer(session) => {
                let value = serde_json::to_value(value)?;
                session
                    .lock()
                    .unwrap()
                    .attributes
                    .insert(key.to_owned(), value);
            }
        }
        Ok(())
    }

    pub fn forget(&self, key: &str) {
        match &self.0 {
            SessionKind::Cookie(session) => session.forget(key),
            SessionKind::Bearer(session) => {
                session.lock().unwrap().attributes.remove(key);
            }
        }
    }

    pub fn regenerate(&self) -> Result<()> {
        match &self.0 {
            SessionKind::Cookie(session) => session.regenerate(),
            SessionKind::Bearer(session) => {
                let mut session = session.lock().unwrap();
                let old_id = std::mem::replace(&mut session.id, laravel::str::random(40));
                session.replaced.get_or_insert(old_id);
                session.write = Write::New;
                Ok(())
            }
        }
    }

    pub fn flush(&self) {
        match &self.0 {
            SessionKind::Cookie(session) => session.flush(),
            SessionKind::Bearer(session) => session.lock().unwrap().attributes.clear(),
        }
    }

    pub fn has_campus_token(&self) -> bool {
        self.get::<Value>("campus_session_token")
            .is_some_and(|token| !token.is_null())
    }
}

#[derive(Clone, Default)]
struct MobileBinding(Arc<Mutex<Option<MobileSession>>>);

pub struct StartPortalSession<T, S> {
    guard: SanctumGuard<T>,
    sessions: S,
    lifetime: Duration,
    force_token: bool,
    php_database: bool,
}

impl<T, S> StartPortalSession<T, S> {
    pub fn new(guard: SanctumGuard<T>, sessions: S, lifetime: Duration) -> Self {
        Self {
            guard,
            sessions,
            lifetime,
            force_token: false,
            php_database: false,
        }
    }

    #[must_use]
    pub fn token_mode(mut self) -> Self {
        self.force_token = true;
        self
    }

    #[must_use]
    pub(crate) fn with_php_database(mut self) -> Self {
        self.php_database = true;
        self
    }
}

impl StartPortalSession<(), ()> {
    pub const TOKEN_REQUEST: &str = "portal_token_request";
    pub const MOBILE_SESSION: &str = "portal_mobile_session";

    pub fn is_token_request(request: &Request) -> bool {
        request.extension::<MobileBinding>().is_some()
    }

    pub fn mobile_session(request: &Request) -> Option<MobileSession> {
        request
            .extension::<MobileBinding>()?
            .0
            .lock()
            .unwrap()
            .clone()
    }

    pub fn bind_mobile_session(request: &Request, session: Option<MobileSession>) {
        if let Some(binding) = request.extension::<MobileBinding>() {
            *binding.0.lock().unwrap() = session;
        }
    }
}

struct CookieSessionEncryption {
    force_token: bool,
}

impl Middleware for CookieSessionEncryption {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        if self.force_token
            || bearer_token(&request).is_some()
            || request.extension::<EncryptCookies>().is_some()
        {
            return Ok(next.run(request).await);
        }
        EncryptCookies::default().handle(request, next).await
    }
}

impl<T: MobileTokenStore, S: SessionStore> IntoMiddleware for StartPortalSession<T, S> {
    fn into_group(self) -> MiddlewareGroup {
        (
            CookieSessionEncryption {
                force_token: self.force_token,
            },
            PortalSessionDriver(self),
        )
            .into_group()
    }
}

struct PortalSessionDriver<T, S>(StartPortalSession<T, S>);

impl<T: MobileTokenStore, S: SessionStore> Middleware for PortalSessionDriver<T, S> {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let Self(start) = self;
        let bearer = bearer_token(&request);
        if !start.force_token && bearer.is_none() {
            return StartSession.handle(request, next).await;
        }

        let mut mobile = start.guard.resolve_mobile(bearer).await?;
        let id = mobile.as_ref().map_or_else(
            || laravel::str::random(40),
            |mobile| mobile.session_id.clone(),
        );
        let stored = match &mobile {
            Some(mobile) => {
                start
                    .sessions
                    .read(&mobile.session_id, start.lifetime)
                    .await?
            }
            None => None,
        };
        let write = if stored.is_some() {
            Write::Existing
        } else {
            Write::New
        };
        let php = if stored.is_none() && mobile.is_some() && start.php_database {
            php_session(&id, start.lifetime).await?
        } else {
            None
        };
        let from_php = php.is_some();
        let attributes: Map<String, Value> = stored
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .or(php)
            .unwrap_or_default();
        if from_php
            && let Some(token) = attributes
                .get("campus_session_token")
                .and_then(Value::as_str)
        {
            super::php_campus::hydrate(token, &id).await?;
        }
        if attributes
            .get("campus_session_token")
            .is_none_or(Value::is_null)
        {
            if let Some(stale) = mobile.as_ref().filter(|_| stored.is_some()) {
                start.guard.revoke_stale(stale).await?;
            }
            mobile = None;
        }
        let session = Arc::new(Mutex::new(TokenSession {
            id,
            attributes,
            write,
            replaced: None,
        }));
        let binding = MobileBinding(Arc::new(Mutex::new(mobile)));
        request.extensions_mut().remove::<Session>();
        request
            .extensions_mut()
            .insert(PortalSession(SessionKind::Bearer(session.clone())));
        request.extensions_mut().insert(binding.clone());
        request.headers_mut().remove(header::COOKIE);
        let mut response = next.run(request).await;
        response.headers_mut().remove(header::SET_COOKIE);

        let (id, attributes, write, replaced) = {
            let mut session = session.lock().unwrap();
            (
                session.id.clone(),
                std::mem::take(&mut session.attributes),
                session.write,
                session.replaced.take(),
            )
        };
        let bound = binding.0.lock().unwrap().take();
        if bound.is_some_and(|bound| bound.session_id == id) && (!from_php || replaced.is_some()) {
            if let Some(previous) = replaced {
                start.sessions.destroy(&previous).await?;
            }
            let payload = serde_json::to_string(&attributes)?;
            start
                .sessions
                .write(&id, payload, start.lifetime, &Identity::default(), write)
                .await?;
        }
        Ok(response)
    }
}
