use super::cookies::PortalCookies;
use super::doh::DohResolver;
use super::login_html::LoginHtml;
use super::{PortalError, PortalUrlGuard, reviewer};
use crate::config::portal::PortalConfig;
use crate::demo::Mode;
use regex::Regex;
use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, HeaderMap, HeaderValue, LOCATION, ORIGIN, REFERER,
};
use reqwest::{Client, ClientBuilder, Method, Request, Response, StatusCode, Url, redirect};
use scraper::{ElementRef, Html, Selector};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const REDIRECT_LIMIT: usize = 5;
const PING_TIMEOUT: Duration = Duration::from_secs(10);
static REFUSAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)\b(?:password|kata\s*sandi|username|nim)\b[^<>]{0,60}?\b(?:salah\b(?:\s+satu\b)?|tidak\s+(?:valid|sesuai|cocok|terdaftar|ditemukan)\b|wrong\b|incorrect\b|invalid\b)|\b(?:invalid|wrong|incorrect)\s+(?:username|password|credentials?|login)\b"
).unwrap()
});

#[derive(Clone)]
pub struct PortalClient {
    pub(super) config: Arc<PortalConfig>,
    guard: PortalUrlGuard,
    configure_transport: Arc<dyn Fn(ClientBuilder) -> ClientBuilder + Send + Sync>,
    sandbox: Option<Mode>,
}

#[derive(Clone)]
pub struct PortalConnection {
    http: Client,
    guard: PortalUrlGuard,
    pub(super) cookies: Arc<PortalCookies>,
    pub(super) config: Arc<PortalConfig>,
    sandbox: Option<Mode>,
    pub(super) reviewer: bool,
}

pub struct LoginResult {
    pub user_info: BTreeMap<String, String>,
    pub connection: PortalConnection,
}

impl PortalClient {
    #[cfg(test)]
    pub(crate) fn for_mock_server(config: PortalConfig) -> Self {
        let guard = PortalUrlGuard::parse(&config.base_url).unwrap();
        Self::with_guard(config, guard).configure_transport(|builder| builder.no_proxy())
    }

    pub fn new(config: PortalConfig) -> Result<Self, PortalError> {
        let guard = PortalUrlGuard::new(&config)?;
        Ok(Self::with_guard(config, guard))
    }

    pub fn configure_transport(
        mut self,
        configure: impl Fn(ClientBuilder) -> ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.configure_transport = Arc::new(configure);
        self
    }

    pub(super) fn with_guard(config: PortalConfig, guard: PortalUrlGuard) -> Self {
        let sandbox = Mode::current();
        Self {
            config: Arc::new(config),
            guard,
            configure_transport: Arc::new(|builder| builder),
            sandbox,
        }
    }

    pub fn guard(&self) -> &PortalUrlGuard {
        &self.guard
    }

    pub(crate) fn request_chain_timeout(
        &self,
        starts_with_write: bool,
        timeout: Option<Duration>,
    ) -> Duration {
        let requests = REDIRECT_LIMIT as u32 + 1 + u32::from(starts_with_write);
        timeout
            .unwrap_or_else(|| Duration::from_secs(self.config.request_timeout))
            .saturating_mul(requests)
    }

    pub fn endpoint(&self, name: &str) -> Result<(Method, Url), PortalError> {
        let endpoint = self
            .config
            .endpoints
            .get(name)
            .ok_or(PortalError::InvalidConfiguration)?;
        let method = endpoint
            .method
            .parse()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        let mut url = Url::parse(&endpoint.url).map_err(|_| PortalError::InvalidConfiguration)?;
        self.guard.assert_allowed(&url)?;
        if !endpoint.default_query.is_empty() {
            url.set_query(None);
            url.query_pairs_mut().extend_pairs(
                endpoint
                    .default_query
                    .iter()
                    .filter(|(_, value)| !value.is_empty()),
            );
        }
        if endpoint.required_params.iter().any(|name| {
            !url.query_pairs()
                .any(|(key, value)| key == *name && !value.is_empty())
        }) {
            return Err(PortalError::InvalidConfiguration);
        }
        Ok((method, url))
    }

    pub(super) fn connect(&self, cookies: PortalCookies) -> Result<PortalConnection, PortalError> {
        let reviewer = cookies.is_reviewer();
        let cookies = Arc::new(cookies);
        let mut headers = HeaderMap::new();
        headers.insert(
            ACCEPT,
            HeaderValue::from_static(
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            ),
        );
        headers.insert(
            ACCEPT_LANGUAGE,
            HeaderValue::from_static("en-US,en;q=0.9,id;q=0.8"),
        );
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=0"));
        let mut builder = Client::builder()
            .default_headers(headers)
            .user_agent(&self.config.scraping.user_agent)
            .timeout(Duration::from_secs(self.config.request_timeout))
            .connect_timeout(PING_TIMEOUT);
        if let Some(resolver) =
            DohResolver::new(&self.config.scraping.secure_dns_url, PING_TIMEOUT)?
        {
            builder = builder.dns_resolver(Arc::new(resolver));
        }
        let http = (self.configure_transport)(builder)
            .redirect(redirect::Policy::none())
            .cookie_provider(cookies.clone())
            .build()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        Ok(PortalConnection {
            http,
            guard: self.guard.clone(),
            cookies,
            config: self.config.clone(),
            sandbox: Mode::current().or(self.sandbox),
            reviewer,
        })
    }

    pub fn endpoint_with_params(
        &self,
        name: &str,
        params: &[(&str, &str)],
    ) -> Result<(Method, Url), PortalError> {
        let endpoint = self
            .config
            .endpoints
            .get(name)
            .ok_or(PortalError::InvalidConfiguration)?;
        let method = endpoint
            .method
            .parse()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        let mut url = Url::parse(&endpoint.url).map_err(|_| PortalError::InvalidConfiguration)?;
        self.guard.assert_allowed(&url)?;
        let mut query: BTreeMap<String, String> = if endpoint.default_query.is_empty() {
            url.query_pairs().into_owned().collect()
        } else {
            endpoint.default_query.clone()
        };
        query.extend(
            params
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        query.retain(|_, value| !value.is_empty());
        if endpoint
            .required_params
            .iter()
            .any(|name| !query.contains_key(name))
        {
            return Err(PortalError::InvalidConfiguration);
        }
        url.set_query(None);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok((method, url))
    }

    pub(super) fn sandbox_connection(&self, mode: Mode) -> Result<PortalConnection, PortalError> {
        let mut connection = self.connect(PortalCookies::default())?;
        connection.sandbox = Some(mode);
        Ok(connection)
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<LoginResult, PortalError> {
        if reviewer::matches_username(&self.config.reviewer, username) {
            if !reviewer::matches_password(&self.config.reviewer, password) {
                return Err(PortalError::CredentialsRefused);
            }
            return Ok(LoginResult {
                user_info: Mode::Demo.identity().1,
                connection: self.connect(PortalCookies::reviewer())?,
            });
        }
        let connection = self.connect(PortalCookies::default())?;
        let (method, login_url) = self.endpoint("login_page")?;
        let page = connection.request(method, login_url, None).await?;
        let reference = page.url().clone();
        let html = response_text(page).await?;
        let form = login_form(&html, username, password)?;
        let action = self.guard.resolve(&form.action, &reference)?;
        let request = connection
            .http
            .post(action.clone())
            .header(REFERER, reference.as_str())
            .header(ORIGIN, reference.origin().ascii_serialization())
            .form(&form.fields)
            .build()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        let response = connection.send(request, false).await?;
        let location = response.url().clone();
        let html = response_text(response).await?;
        if refused(&html) {
            return Err(PortalError::CredentialsRefused);
        }
        let lower = html.to_lowercase();
        if lower.contains("session loading") {
            let refresh = meta_refresh(&html).ok_or(PortalError::LoginUnconfirmed)?;
            let url = self.guard.resolve(&refresh, &location)?;
            let refreshed = connection.request(Method::GET, url, None).await?;
            let refreshed = response_text(refreshed).await?;
            if refused(&refreshed) {
                return Err(PortalError::CredentialsRefused);
            }
            if session_expired(&refreshed) {
                return Err(PortalError::LoginUnconfirmed);
            }
        } else if !(location != action
            && ["dashboard", "student"]
                .iter()
                .any(|value| location.as_str().contains(value)))
            && ![
                "dashboard",
                "mahasiswa",
                "student",
                "selamat datang",
                "welcome",
            ]
            .iter()
            .any(|value| lower.contains(value))
        {
            return Err(PortalError::LoginUnconfirmed);
        }
        let dashboard = self.dashboard(&connection, None).await?;
        if !authenticated(&dashboard) {
            return Err(if refused(&dashboard) {
                PortalError::CredentialsRefused
            } else {
                PortalError::LoginUnconfirmed
            });
        }
        Ok(LoginResult {
            user_info: extract_user_info(&dashboard),
            connection,
        })
    }

    pub async fn is_session_alive(
        &self,
        connection: &PortalConnection,
    ) -> Result<bool, PortalError> {
        if connection.reviewer {
            return Ok(true);
        }
        Ok(authenticated(
            &self.dashboard(connection, Some(PING_TIMEOUT)).await?,
        ))
    }

    pub async fn logout(&self, connection: &PortalConnection) {
        if connection.reviewer {
            return;
        }
        for name in ["student_logout", "sipandai_logout"] {
            if let Ok((method, url)) = self.endpoint(name) {
                let _ = connection.request(method, url, Some(PING_TIMEOUT)).await;
            }
        }
    }

    async fn dashboard(
        &self,
        connection: &PortalConnection,
        timeout: Option<Duration>,
    ) -> Result<String, PortalError> {
        let (method, url) = self.endpoint("dashboard")?;
        response_text(connection.request(method, url, timeout).await?).await
    }
}

impl PortalConnection {
    fn fixture_mode(&self) -> Option<Mode> {
        if self.reviewer {
            Some(Mode::Demo)
        } else {
            Mode::current().or(self.sandbox)
        }
    }

    pub async fn post_form(
        &self,
        url: Url,
        referer: &Url,
        fields: &BTreeMap<String, String>,
    ) -> Result<Response, PortalError> {
        let request = self.http.post(url).form(fields);
        self.send_write(request, referer).await
    }

    pub async fn post_multipart(
        &self,
        url: Url,
        referer: &Url,
        form: reqwest::multipart::Form,
        timeout: Duration,
    ) -> Result<Response, PortalError> {
        let request = self.http.post(url).multipart(form).timeout(timeout);
        self.send_write(request, referer).await
    }

    async fn send_write(
        &self,
        builder: reqwest::RequestBuilder,
        referer: &Url,
    ) -> Result<Response, PortalError> {
        self.guard.assert_allowed(referer)?;
        let request = builder
            .header(REFERER, referer.as_str())
            .header(ORIGIN, referer.origin().ascii_serialization())
            .build()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        self.guard.assert_allowed(request.url())?;
        if let Some(mode) = self.fixture_mode() {
            return mode.respond(&self.config, &self.guard, &request).await;
        }
        let timeout = request.timeout().copied();
        let response = self
            .http
            .execute(request)
            .await
            .map_err(|_| PortalError::Connection)?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .ok_or(PortalError::InvalidResponse)?;
            let url = self.guard.resolve(
                location.to_str().map_err(|_| PortalError::InvalidUrl)?,
                response.url(),
            )?;
            if !matches!(
                status,
                StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER
            ) {
                return Err(PortalError::InvalidResponse);
            }
            let mut request = self
                .http
                .get(url)
                .header(REFERER, response.url().as_str())
                .build()
                .map_err(|_| PortalError::InvalidConfiguration)?;
            *request.timeout_mut() = timeout;
            return self.send(request, false).await;
        }
        response
            .error_for_status()
            .map_err(|_| PortalError::Connection)
    }

    pub async fn get(&self, url: Url) -> Result<Response, PortalError> {
        self.request(Method::GET, url, None).await
    }

    pub async fn get_campus_file(&self, reference: &str) -> Result<Response, PortalError> {
        let url = self.guard.assert_campus_file_url(reference)?;
        let request = self
            .http
            .get(url)
            .build()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        self.send(request, true).await
    }

    async fn request(
        &self,
        method: Method,
        url: Url,
        timeout: Option<Duration>,
    ) -> Result<Response, PortalError> {
        let mut request = self
            .http
            .request(method, url)
            .build()
            .map_err(|_| PortalError::InvalidConfiguration)?;
        *request.timeout_mut() = timeout;
        self.send(request, false).await
    }

    async fn send(&self, mut request: Request, static_file: bool) -> Result<Response, PortalError> {
        for redirects in 0..=REDIRECT_LIMIT {
            self.guard.assert_allowed(request.url())?;
            if static_file
                && self.guard.campus_file_url(request.url().as_str()).as_ref()
                    != Some(request.url())
            {
                return Err(PortalError::InvalidUrl);
            }
            if let Some(mode) = self.fixture_mode() {
                return mode.respond(&self.config, &self.guard, &request).await;
            }
            let previous = request
                .try_clone()
                .ok_or(PortalError::InvalidConfiguration)?;
            let response = self
                .http
                .execute(request)
                .await
                .map_err(|_| PortalError::Connection)?;
            let status = response.status();
            if matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) && let Some(location) = response.headers().get(LOCATION)
            {
                if redirects == REDIRECT_LIMIT {
                    return Err(PortalError::Connection);
                }
                let mut url = previous
                    .url()
                    .join(location.to_str().map_err(|_| PortalError::InvalidUrl)?)
                    .map_err(|_| PortalError::InvalidUrl)?;
                url.set_fragment(None);
                self.guard.assert_allowed(&url)?;
                let next = if status == StatusCode::SEE_OTHER && previous.method() != Method::HEAD {
                    let mut next = self
                        .http
                        .get(url)
                        .build()
                        .map_err(|_| PortalError::InvalidConfiguration)?;
                    *next.timeout_mut() = previous.timeout().copied();
                    next
                } else {
                    let mut next = previous
                        .try_clone()
                        .ok_or(PortalError::InvalidConfiguration)?;
                    *next.url_mut() = url;
                    next
                };
                request = next;
                let mut referer = previous.url().clone();
                referer.set_fragment(None);
                request.headers_mut().insert(
                    REFERER,
                    HeaderValue::from_str(referer.as_str()).map_err(|_| PortalError::InvalidUrl)?,
                );
                continue;
            }
            return response
                .error_for_status()
                .map_err(|_| PortalError::Connection);
        }
        Err(PortalError::Connection)
    }
}

async fn response_text(response: Response) -> Result<String, PortalError> {
    response.text().await.map_err(|_| PortalError::Connection)
}

struct LoginForm {
    action: String,
    fields: BTreeMap<String, String>,
}

fn login_form(html: &str, username: &str, password: &str) -> Result<LoginForm, PortalError> {
    let page = LoginHtml::parse(html);
    if html.trim().is_empty()
        || ["error", "not found", "404"]
            .iter()
            .any(|value| title(&page.document).contains(value))
    {
        return Err(PortalError::LoginUnconfirmed);
    }
    let forms = Selector::parse("form").unwrap();
    let inputs = Selector::parse("input").unwrap();
    let forms = page.document.select(&forms).collect::<Vec<_>>();
    let form = forms
        .iter()
        .copied()
        .find(|form| {
            form.value()
                .attr("action")
                .is_some_and(|action| action.contains("loginact"))
        })
        .or_else(|| {
            forms.iter().copied().find(|form| {
                page.inputs(*form, &inputs)
                    .any(|input| input_type(input, "password"))
            })
        })
        .or_else(|| forms.first().copied())
        .ok_or(PortalError::LoginUnconfirmed)?;
    let mut fields = BTreeMap::new();
    let mut user_field = None;
    let mut password_found = false;
    for input in page.inputs(form, &inputs) {
        let value = input.value();
        let Some(name) = value.attr("name").filter(|name| !name.is_empty()) else {
            continue;
        };
        if name == "txt_username"
            || (user_field.is_none() && (input_type(input, "text") || input_type(input, "email")))
        {
            user_field = Some(name);
        }
        let submitted = if name == "txt_password" || input_type(input, "password") {
            password_found = true;
            password
        } else {
            value.attr("value").unwrap_or_default()
        };
        fields.insert(name.to_owned(), submitted.to_owned());
    }
    let user_field = user_field
        .filter(|_| password_found)
        .ok_or(PortalError::LoginUnconfirmed)?;
    fields.insert(user_field.to_owned(), username.to_owned());
    Ok(LoginForm {
        action: form.value().attr("action").unwrap_or_default().to_owned(),
        fields,
    })
}

fn input_type(input: ElementRef<'_>, kind: &str) -> bool {
    input
        .value()
        .attr("type")
        .unwrap_or("text")
        .eq_ignore_ascii_case(kind)
}

fn node_text(node: ElementRef<'_>) -> String {
    node.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn title(doc: &Html) -> String {
    doc.select(&Selector::parse("title").unwrap())
        .next()
        .map(node_text)
        .unwrap_or_default()
        .to_lowercase()
}

fn meta_refresh(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let meta = Selector::parse("meta[http-equiv][content]").unwrap();
    doc.select(&meta)
        .filter(|element| {
            element
                .value()
                .attr("http-equiv")
                .is_some_and(|value| value.eq_ignore_ascii_case("refresh"))
        })
        .find_map(|element| {
            let (_, destination) = element.value().attr("content")?.split_once(';')?;
            let (key, url) = destination.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("url")
                .then(|| url.trim().trim_matches(['\'', '"']).to_owned())
        })
}

fn is_login_page(html: &str) -> bool {
    let doc = Html::parse_document(html);
    doc.select(&Selector::parse("input[name]").unwrap())
        .any(|input| {
            input
                .value()
                .attr("name")
                .is_some_and(|name| name.eq_ignore_ascii_case("txt_password"))
        })
}

fn refused(html: &str) -> bool {
    is_login_page(html)
        || REFUSAL.find_iter(html).any(|matched| {
            !matched
                .as_str()
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
                .ends_with(&["salah".to_owned(), "satu".to_owned()])
        })
}

fn authenticated_marker(html: &str) -> bool {
    let html = html.to_lowercase();
    [
        "dashboard mahasiswa",
        "mod=logout",
        "act=dashboard",
        "student dashboard",
        "selamat datang",
    ]
    .iter()
    .any(|marker| html.contains(marker))
}

fn session_expired(html: &str) -> bool {
    let title = title(&Html::parse_document(html));
    [
        "session expired",
        "session timeout",
        "login kembali",
        "silahkan login",
        "your session has expired",
        "login required",
    ]
    .iter()
    .any(|value| title.contains(value))
        || (html.trim().len() < 100 && !authenticated_marker(html))
}

fn authenticated(html: &str) -> bool {
    !session_expired(html) && !is_login_page(html) && authenticated_marker(html)
}

fn extract_user_info(html: &str) -> BTreeMap<String, String> {
    let doc = Html::parse_document(html);
    let mut user_info = BTreeMap::new();
    for (key, selectors) in [
        (
            "name",
            &[
                ".student-name",
                ".user-name",
                "h1",
                ".profile-name",
                "[data-student-name]",
            ][..],
        ),
        (
            "student_id",
            &[".student-id", ".nim", ".user-id", "[data-student-id]"][..],
        ),
        (
            "department",
            &[
                ".department",
                ".program",
                ".study-program",
                ".jurusan",
                ".prodi",
            ][..],
        ),
    ] {
        if let Some(value) = selectors.iter().find_map(|selector| {
            doc.select(&Selector::parse(selector).unwrap())
                .next()
                .map(node_text)
        }) {
            user_info.insert(key.to_owned(), value);
        }
    }
    let cells = Selector::parse("td").unwrap();
    for row in doc.select(&Selector::parse(".table tr").unwrap()) {
        let mut row = row.select(&cells);
        let (Some(label), Some(value)) = (row.next(), row.nth(1)) else {
            continue;
        };
        let (key, alias) = match node_text(label).to_lowercase().as_str() {
            "nama" | "name" => ("name", "nama"),
            "nim" | "n i m" | "student id" => ("student_id", "nim"),
            "program studi" | "prodi" | "jurusan" => ("department", "program_studi"),
            _ => continue,
        };
        if user_info.get(key).is_none_or(String::is_empty) {
            let value = node_text(value);
            user_info.insert(key.to_owned(), value.clone());
            user_info.insert(alias.to_owned(), value);
        }
    }
    user_info
}
