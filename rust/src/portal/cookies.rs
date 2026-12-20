use cookie::Cookie;
use cookie::time::OffsetDateTime;
use reqwest::Url;
use reqwest::cookie::CookieStore;
use reqwest::header::HeaderValue;
use serde::Deserialize;
use std::sync::Mutex;

use super::{PortalError, reviewer};

#[derive(Default)]
pub(super) struct PortalCookies(Mutex<cookie_store::CookieStore>);

#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub(super) enum PhpCookies {
    Encrypted(String),
    Plain(Vec<PhpCookie>),
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct PhpCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    expires: Option<i64>,
    #[serde(default)]
    secure: bool,
    #[serde(default)]
    http_only: bool,
}

impl PhpCookies {
    pub(super) fn open(&self) -> Option<PortalCookies> {
        let decoded;
        let cookies = match self {
            Self::Encrypted(payload) => {
                decoded = serde_json::from_str::<Vec<PhpCookie>>(
                    &laravel::crypt::decrypt_string(payload).ok()?,
                )
                .ok()?;
                &decoded
            }
            Self::Plain(cookies) => cookies,
        };
        let mut store = cookie_store::CookieStore::default();
        for cookie in cookies {
            cookie.insert(&mut store);
        }
        Some(PortalCookies(Mutex::new(store)))
    }
}

impl PhpCookie {
    fn insert(&self, store: &mut cookie_store::CookieStore) {
        let domain = self.domain.trim_start_matches('.');
        let Ok(url) = Url::parse(&format!("https://{domain}/")) else {
            return;
        };
        if url.host_str() != Some(domain)
            && !url
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case(domain))
        {
            return;
        }
        let mut cookie = Cookie::build((&self.name, &self.value))
            .path(&self.path)
            .secure(self.secure)
            .http_only(self.http_only);
        if self.domain.starts_with('.') {
            cookie = cookie.domain(domain);
        }
        if let Some(expires) = self.expires {
            let Ok(expires) = OffsetDateTime::from_unix_timestamp(expires) else {
                return;
            };
            cookie = cookie.expires(expires);
        }
        let _ = store.insert_raw(&cookie.build(), &url);
    }
}

impl PortalCookies {
    pub(super) fn reviewer() -> Self {
        let cookies = Self::default();
        PhpCookie {
            name: reviewer::MARKER_COOKIE.into(),
            value: "1".into(),
            domain: reviewer::MARKER_DOMAIN.into(),
            path: "/".into(),
            expires: None,
            secure: false,
            http_only: true,
        }
        .insert(&mut cookies.0.lock().unwrap());
        cookies
    }

    pub(super) fn is_reviewer(&self) -> bool {
        self.0.lock().is_ok_and(|store| {
            store
                .get(reviewer::MARKER_DOMAIN, "/", reviewer::MARKER_COOKIE)
                .is_some()
        })
    }

    pub(super) fn restore(snapshot: &str) -> Result<Self, PortalError> {
        cookie_store::serde::json::load(snapshot.as_bytes())
            .map(|store| Self(Mutex::new(store)))
            .map_err(|_| PortalError::SessionStorage)
    }

    pub(super) fn snapshot(&self) -> Result<String, PortalError> {
        let mut bytes = Vec::new();
        let cookies = self.0.lock().map_err(|_| PortalError::SessionStorage)?;
        cookie_store::serde::json::save_incl_expired_and_nonpersistent(&cookies, &mut bytes)
            .map_err(|_| PortalError::SessionStorage)?;
        String::from_utf8(bytes).map_err(|_| PortalError::SessionStorage)
    }

    pub(super) fn values(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|cookies| {
                cookies
                    .iter_unexpired()
                    .map(|cookie| cookie.value().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl CookieStore for PortalCookies {
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        if let Ok(mut cookies) = self.0.lock() {
            cookies.store_response_cookies(
                headers.filter_map(|header| {
                    Cookie::parse(header.to_str().ok()?)
                        .ok()
                        .map(Cookie::into_owned)
                }),
                url,
            );
        }
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        let cookies = self.0.lock().ok()?;
        let header = cookies
            .get_request_values(url)
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        if header.is_empty() {
            return None;
        }
        let mut header = HeaderValue::from_str(&header).ok()?;
        header.set_sensitive(true);
        Some(header)
    }
}
