mod anthropic;
mod gemini;
mod openai;

use std::time::{Duration, Instant};

use laravel::cache;
use reqwest::{Client, RequestBuilder, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::notebook::NotebookConfig;
use crate::config::services::{
    AnthropicConfig, GeminiConfig, OpenAiCompatibleConfig, ServicesConfig,
};

pub(super) const MAX_INLINE_BYTES: usize = 19 * 1024 * 1024;
const MIN_RETRY_TIME: Duration = Duration::from_secs(8);
const REJECTION_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Gemini,
    Anthropic,
    OpenAi,
}

impl Provider {
    fn resolve(name: &str) -> Result<Self, AiError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "gemini" => Ok(Self::Gemini),
            "anthropic" => Ok(Self::Anthropic),
            "openai" | "openai_compatible" => Ok(Self::OpenAi),
            _ => Err(AiError::UnknownProvider),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuredOutput {
    JsonSchema,
    JsonObject,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub pdf_input: bool,
    pub image_input: bool,
    pub structured_output: StructuredOutput,
    pub max_output_tokens: u32,
    pub max_inline_bytes: usize,
    pub max_image_bytes: Option<usize>,
}

impl Capabilities {
    pub fn accepts(self, mime: &str) -> bool {
        if is_image(mime) {
            self.image_input
        } else {
            mime.eq_ignore_ascii_case("application/pdf") && self.pdf_input
        }
    }

    pub fn max_bytes_for(self, mime: &str) -> usize {
        if is_image(mime) {
            self.max_image_bytes.unwrap_or(self.max_inline_bytes)
        } else {
            self.max_inline_bytes
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone)]
pub enum Part {
    Text(String),
    File { mime: String, bytes: Vec<u8> },
}

#[derive(Clone)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

impl Message {
    pub fn user(parts: Vec<Part>) -> Self {
        Self {
            role: Role::User,
            parts,
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            parts: vec![Part::Text(text.into())],
        }
    }
}

#[derive(Clone, Default)]
pub struct AiRequest {
    pub messages: Vec<Message>,
    pub system: Option<String>,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f64>,
    pub json_schema: Option<Value>,
    pub budget_seconds: Option<u64>,
    pub attempt_timeout_seconds: Option<u64>,
    pub keep_blocked_text: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    End,
    Length,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiResult {
    pub text: String,
    pub finish_reason: Option<String>,
    pub model: String,
    pub truncated: bool,
    pub thoughts_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub stop: Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ConfigurationProblem {
    Key,
    Model,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AiError {
    #[error("Unknown Notebook AI provider")]
    UnknownProvider,
    #[error("Could not initialize the Notebook AI HTTP client")]
    HttpClient,
    #[error("{0} belum dikonfigurasi.")]
    NotConfigured(String),
    #[error("Notebook AI rejected its {0:?} settings")]
    Misconfigured(ConfigurationProblem),
    #[error(
        "Model AI yang dipakai server tidak bisa membaca PDF hasil pindaian atau gambar; tempel teksnya atau unggah DOCX/PPTX."
    )]
    UnsupportedInput,
    #[error("Notebook AI rejected the request")]
    Rejected,
    #[error("Notebook AI is unavailable")]
    Unavailable,
    #[error("Notebook AI timed out")]
    TimedOut,
    #[error("Notebook AI blocked the answer")]
    Blocked,
    #[error("Notebook AI returned an empty answer")]
    EmptyAnswer,
    #[error("Notebook AI reached its output limit before answering")]
    OutputExhausted,
}

#[derive(Clone)]
enum Driver {
    Gemini(GeminiConfig, Option<i64>),
    Anthropic(AnthropicConfig),
    OpenAi(OpenAiCompatibleConfig),
}

struct Endpoint<'a> {
    key: Option<&'a str>,
    base_url: &'a str,
    model: Option<&'a str>,
    fallback: Option<&'a str>,
    timeout: u64,
    retry_delay_ms: u64,
}

#[derive(Clone)]
pub struct AiClient {
    driver: Driver,
    http: Client,
    request_budget: u64,
}

pub struct AiProviders {
    chat: AiClient,
    ingest: AiClient,
    pub(super) ingest_budget: u64,
}

impl AiProviders {
    /// Constructs clients from trusted application configuration, not user-supplied endpoints.
    pub fn new(notebook: &NotebookConfig, services: &ServicesConfig) -> Result<Self, AiError> {
        let chat = Provider::resolve(&notebook.ai.provider)?;
        let ingest = notebook
            .ai
            .ingest_provider
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .map(Provider::resolve)
            .transpose()?
            .unwrap_or(chat);
        let http = Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|_| AiError::HttpClient)?;
        let request_budget = notebook
            .ai
            .request_budget
            .unwrap_or(services.gemini.request_budget);
        let build = |provider| AiClient {
            driver: match provider {
                Provider::Gemini => {
                    Driver::Gemini(services.gemini.clone(), notebook.thinking_budget)
                }
                Provider::Anthropic => Driver::Anthropic(services.anthropic.clone()),
                Provider::OpenAi => Driver::OpenAi(services.openai_compatible.clone()),
            },
            http: http.clone(),
            request_budget,
        };
        let chat_client = build(chat);
        Ok(Self {
            ingest: if ingest == chat {
                chat_client.clone()
            } else {
                build(ingest)
            },
            chat: chat_client,
            ingest_budget: notebook
                .ai
                .ingest_budget
                .unwrap_or(services.gemini.ingest_budget),
        })
    }

    pub fn chat(&self) -> &AiClient {
        &self.chat
    }

    pub fn ingest(&self) -> &AiClient {
        &self.ingest
    }
}

impl AiClient {
    pub fn provider(&self) -> Provider {
        match self.driver {
            Driver::Gemini(..) => Provider::Gemini,
            Driver::Anthropic(_) => Provider::Anthropic,
            Driver::OpenAi(_) => Provider::OpenAi,
        }
    }

    pub fn label(&self) -> &str {
        match &self.driver {
            Driver::Gemini(..) => "Google Gemini",
            Driver::Anthropic(_) => "Anthropic Claude",
            Driver::OpenAi(config) => non_empty(&config.label).unwrap_or("OpenAI"),
        }
    }

    pub fn recipient(&self) -> String {
        let provider = self.provider();
        let host = Url::parse(self.driver.settings().base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned));
        match (provider, host.as_deref()) {
            (_, None)
            | (Provider::Gemini, Some("generativelanguage.googleapis.com"))
            | (Provider::Anthropic, Some("api.anthropic.com")) => provider.name().into(),
            (_, Some(host)) => format!("{}@{host}", provider.name()),
        }
    }

    pub fn free_tier(&self) -> bool {
        match &self.driver {
            Driver::Gemini(config, _) => config.free_tier,
            Driver::Anthropic(_) => false,
            Driver::OpenAi(config) => config.free_tier,
        }
    }

    pub fn capabilities(&self) -> Capabilities {
        match &self.driver {
            Driver::Gemini(..) => gemini::capabilities(),
            Driver::Anthropic(config) => anthropic::capabilities(config),
            Driver::OpenAi(config) => openai::capabilities(config),
        }
    }

    pub fn is_configured(&self) -> bool {
        let settings = self.driver.settings();
        if self.provider() == Provider::OpenAi {
            settings.model.and_then(non_empty).is_some()
                && non_empty(settings.base_url).is_some()
                && (settings.key.is_some() || openai::keyless_host(settings.base_url))
        } else {
            settings.key.is_some()
        }
    }

    fn rejection_key(&self) -> String {
        let settings = self.driver.settings();
        let reasoning = match &self.driver {
            Driver::Gemini(_, budget) => json!(budget),
            Driver::Anthropic(config) => json!([config.effort, config.thinking_headroom]),
            Driver::OpenAi(_) => Value::Null,
        };
        let fingerprint = Sha256::digest(
            json!([
                settings.key,
                settings.model,
                settings.fallback,
                settings.base_url,
                reasoning
            ])
            .to_string(),
        );
        format!(
            "notebook-ai:misconfigured:{}:{fingerprint:x}",
            self.provider().name()
        )
    }

    pub async fn misconfiguration(&self) -> Option<ConfigurationProblem> {
        if !self.is_configured() {
            return None;
        }
        cache::get(&self.rejection_key()).await.ok().flatten()
    }

    pub async fn is_usable(&self) -> bool {
        self.is_configured() && self.misconfiguration().await.is_none()
    }

    pub async fn generate(&self, request: &AiRequest) -> Result<AiResult, AiError> {
        if !self.is_configured() {
            return Err(AiError::NotConfigured(self.label().into()));
        }
        if let Some(cause) = self.misconfiguration().await {
            return Err(AiError::Misconfigured(cause));
        }
        let capabilities = self.capabilities();
        for part in request.messages.iter().flat_map(|message| &message.parts) {
            if let Part::File { mime, bytes } = part {
                if !capabilities.accepts(mime) {
                    return Err(AiError::UnsupportedInput);
                }
                if bytes.len() > capabilities.max_bytes_for(mime) {
                    return Err(AiError::Rejected);
                }
            }
        }
        let settings = self.driver.settings();
        let budget =
            Duration::from_secs(request.budget_seconds.unwrap_or(self.request_budget).max(1));
        let start = Instant::now();
        let remaining = || budget.saturating_sub(start.elapsed());
        let timeout = Duration::from_secs(
            request
                .attempt_timeout_seconds
                .unwrap_or(settings.timeout)
                .max(10),
        );
        let mut payload = self.driver.payload(request, capabilities);
        let mut causes = Vec::new();
        let mut attempts = 0;
        let mut last_error = AiError::Unavailable;
        for model in [
            settings.model,
            settings
                .fallback
                .filter(|fallback| Some(*fallback) != settings.model),
        ]
        .into_iter()
        .flatten()
        {
            if attempts > 0 && remaining() < MIN_RETRY_TIME {
                break;
            }
            attempts += 1;
            if self.provider() != Provider::Gemini {
                payload["model"] = json!(model);
            }
            match self.send(model, &payload, remaining, timeout).await {
                Ok((status, body)) if (200..300).contains(&status) => {
                    let mut result = self.driver.parse(&body, model)?;
                    if result.truncated && remaining() >= MIN_RETRY_TIME {
                        let limit = self.driver.limit(&mut payload);
                        if let Some(original) = limit.as_u64() {
                            let larger = (u64::from(capabilities.max_output_tokens)).min(
                                original
                                    .saturating_mul(2)
                                    .saturating_add(result.thoughts_tokens.unwrap_or(0)),
                            );
                            if larger > original {
                                *limit = json!(larger);
                                if let Ok((status, body)) =
                                    self.send(model, &payload, remaining, timeout).await
                                    && (200..300).contains(&status)
                                {
                                    match self.driver.parse(&body, model) {
                                        Ok(more)
                                            if !more.truncated
                                                || more.text.chars().count()
                                                    >= result.text.chars().count() =>
                                        {
                                            result = more
                                        }
                                        Err(AiError::Blocked) => return Err(AiError::Blocked),
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    if result.stop == Stop::Blocked
                        && !request.keep_blocked_text
                        && self.provider() != Provider::Gemini
                    {
                        return Err(AiError::Blocked);
                    }
                    return if result.text.is_empty() {
                        Err(AiError::OutputExhausted)
                    } else {
                        Ok(result)
                    };
                }
                Ok((status, body)) => {
                    last_error = AiError::Unavailable;
                    if let Some(cause) = self.driver.configuration_problem(status, &body) {
                        causes.push(cause);
                        if cause == ConfigurationProblem::Key {
                            break;
                        }
                    } else if status == 400 {
                        return Err(AiError::Rejected);
                    }
                }
                Err(error) => last_error = error,
            }
        }
        if !causes.is_empty() && causes.len() == attempts {
            let cause = if causes.contains(&ConfigurationProblem::Key) {
                ConfigurationProblem::Key
            } else {
                ConfigurationProblem::Model
            };
            let _ = cache::put(&self.rejection_key(), cause, REJECTION_TTL).await;
            return Err(AiError::Misconfigured(cause));
        }
        Err(last_error)
    }

    async fn send(
        &self,
        model: &str,
        payload: &Value,
        remaining: impl Fn() -> Duration,
        timeout: Duration,
    ) -> Result<(u16, Value), AiError> {
        let settings = self.driver.settings();
        let delay = Duration::from_millis(settings.retry_delay_ms);
        for attempt in 0..2 {
            let time = remaining().min(timeout);
            if time.is_zero() {
                return Err(AiError::TimedOut);
            }
            let response = self
                .driver
                .post(&self.http, model, &settings)?
                .header("accept", "application/json")
                .timeout(time)
                .json(payload)
                .send()
                .await;
            let result = match response {
                Ok(response) => {
                    let status = response.status().as_u16();
                    match response.json::<Value>().await {
                        Ok(body) => Ok((status, body)),
                        Err(error) if error.is_timeout() => Err(AiError::TimedOut),
                        Err(_) => Ok((status, Value::Null)),
                    }
                }
                Err(error) if error.is_timeout() && !error.is_connect() => Err(AiError::TimedOut),
                Err(_) => Err(AiError::Unavailable),
            };
            let retry = match &result {
                Ok((status, _)) => {
                    matches!(status, 429 | 500 | 502 | 503 | 504)
                        || (*status == 529 && self.provider() == Provider::Anthropic)
                }
                Err(_) => true,
            };
            if attempt == 1 || !retry || remaining().saturating_sub(delay) < MIN_RETRY_TIME {
                return result;
            }
            tokio::time::sleep(delay).await;
        }
        unreachable!()
    }
}

impl Driver {
    fn settings(&self) -> Endpoint<'_> {
        macro_rules! endpoint {
            ($settings:expr, $model:expr) => {
                Endpoint {
                    key: $settings.key.as_deref().and_then(non_empty),
                    base_url: $settings.base_url.trim().trim_end_matches('/'),
                    model: $model,
                    fallback: $settings.fallback_model.as_deref().and_then(non_empty),
                    timeout: $settings.timeout,
                    retry_delay_ms: $settings.retry_delay_ms,
                }
            };
        }
        match self {
            Self::Gemini(config, _) => endpoint!(config, non_empty(&config.model)),
            Self::Anthropic(config) => endpoint!(config, non_empty(&config.model)),
            Self::OpenAi(config) => endpoint!(config, config.model.as_deref().and_then(non_empty)),
        }
    }

    fn payload(&self, request: &AiRequest, capabilities: Capabilities) -> Value {
        match self {
            Self::Gemini(_, budget) => gemini::payload(request, *budget),
            Self::Anthropic(config) => anthropic::payload(request, config, capabilities),
            Self::OpenAi(config) => openai::payload(request, config, capabilities),
        }
    }

    fn limit<'a>(&self, payload: &'a mut Value) -> &'a mut Value {
        match self {
            Self::Gemini(..) => &mut payload["generationConfig"]["maxOutputTokens"],
            Self::Anthropic(_) => &mut payload["max_tokens"],
            Self::OpenAi(config) => &mut payload[openai::token_parameter(config)],
        }
    }

    fn post(
        &self,
        http: &Client,
        model: &str,
        settings: &Endpoint<'_>,
    ) -> Result<RequestBuilder, AiError> {
        let base = settings.base_url;
        let key = settings.key.unwrap_or_default();
        Ok(match self {
            Self::Gemini(..) => {
                let mut url = Url::parse(&format!("{base}/models"))
                    .map_err(|_| AiError::Misconfigured(ConfigurationProblem::Model))?;
                url.path_segments_mut()
                    .map_err(|_| AiError::Misconfigured(ConfigurationProblem::Model))?
                    .push(&format!("{model}:generateContent"));
                http.post(url).header("x-goog-api-key", key)
            }
            Self::Anthropic(config) => http
                .post(format!("{base}/v1/messages"))
                .header("x-api-key", key)
                .header(
                    "anthropic-version",
                    non_empty(&config.version).unwrap_or("2026-10-21"),
                ),
            Self::OpenAi(_) => {
                let post = http.post(format!("{base}/chat/completions"));
                if key.is_empty() {
                    post
                } else {
                    post.bearer_auth(key)
                }
            }
        })
    }

    fn parse(&self, body: &Value, model: &str) -> Result<AiResult, AiError> {
        match self {
            Self::Gemini(..) => gemini::parse(body, model),
            Self::Anthropic(_) => anthropic::parse(body, model),
            Self::OpenAi(_) => openai::parse(body, model),
        }
    }

    fn configuration_problem(&self, status: u16, body: &Value) -> Option<ConfigurationProblem> {
        match status {
            401 | 403 => return Some(ConfigurationProblem::Key),
            404 => return Some(ConfigurationProblem::Model),
            _ => {}
        }
        match self {
            Self::Gemini(..) => gemini::configuration_problem(status, body),
            Self::Anthropic(_) => anthropic::configuration_problem(status, body),
            Self::OpenAi(_) => openai::configuration_problem(status, body),
        }
    }
}

fn is_image(mime: &str) -> bool {
    mime.get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
}

fn non_empty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn entries(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn field_text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn schema_dialect(mut schema: Value, remove: &[&str], uppercase_types: bool) -> Value {
    if let Some(fields) = schema.as_object_mut() {
        for key in remove {
            fields.remove(*key);
        }
        if uppercase_types
            && let Some(kind) = fields
                .get_mut("type")
                .and_then(|value| value.as_str().map(str::to_ascii_uppercase))
        {
            fields.insert("type".into(), json!(kind));
        }
        if let Some(items) = fields.get_mut("items") {
            *items = schema_dialect(items.take(), remove, uppercase_types);
        }
        if let Some(properties) = fields.get_mut("properties").and_then(Value::as_object_mut) {
            for property in properties.values_mut() {
                *property = schema_dialect(property.take(), remove, uppercase_types);
            }
        }
    }
    schema
}

fn finish(mut result: AiResult) -> Result<AiResult, AiError> {
    result.text = result.text.trim().to_owned();
    if result.text.is_empty() && (result.stop == Stop::Blocked || !result.truncated) {
        Err(if result.stop == Stop::Blocked {
            AiError::Blocked
        } else {
            AiError::EmptyAnswer
        })
    } else {
        Ok(result)
    }
}
