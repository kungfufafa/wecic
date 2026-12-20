use cookie::Cookie;
use reqwest::Url;
use reqwest::cookie::CookieStore;
use reqwest::header::HeaderValue;
use std::sync::Mutex;

use super::{PortalError, reviewer};

#[derive(Default)]
pub(super) struct PortalCookies(Mutex<cookie_store::CookieStore>);

impl PortalCookies {
    pub(super) fn reviewer() -> Self {
        let cookies = Self::default();
        let url = Url::parse(&format!("https://{}/", reviewer::MARKER_DOMAIN)).unwrap();
        let marker = Cookie::build((reviewer::MARKER_COOKIE, "1"))
            .path("/")
            .http_only(true)
            .build();
        let _ = cookies.0.lock().unwrap().insert_raw(&marker, &url);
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
