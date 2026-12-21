use std::net::IpAddr;

use laravel::Result;
use laravel::crypt;
use laravel::db::{self, col, values};
use laravel::http::{Request, Response};
use serde_json::{Value, json};
use url::Url;

use crate::config::{notebook::NotebookConfig, services::ServicesConfig};
use crate::models::NotebookAiSetting;
use crate::notebook::ai::{
    AiClient, AiError, AiProviders, AiRequest, AiResult, ConfigurationProblem, Provider,
};

use super::{auth::owner, consent::Processors, finish, invalid, status};

const TABLE: &str = "notebook_ai_settings";
const PROVIDERS: [(&str, &str, &str, &str); 3] = [
    (
        "gemini",
        "Google Gemini",
        "gemini_api_key",
        "clear_gemini_api_key",
    ),
    (
        "anthropic",
        "Anthropic Claude",
        "anthropic_api_key",
        "clear_anthropic_api_key",
    ),
    (
        "openai",
        "OpenAI-compatible",
        "openai_api_key",
        "clear_openai_api_key",
    ),
];

#[derive(Default)]
pub(super) struct OwnerSettings {
    provider: Option<String>,
    keys: [Option<String>; 3],
    base_url: Option<String>,
    model: Option<String>,
}

impl OwnerSettings {
    pub(super) async fn load(owner: &str) -> Result<Self> {
        Ok(NotebookAiSetting::query()
            .filter(NotebookAiSetting::for_owner(owner))
            .first()
            .await?
            .map_or_else(Self::default, |row| Self {
                provider: row.provider,
                keys: [
                    row.gemini_api_key.map(|key| key.into_inner()),
                    row.anthropic_api_key.map(|key| key.into_inner()),
                    row.openai_api_key.map(|key| key.into_inner()),
                ],
                base_url: row.openai_base_url,
                model: row.openai_model,
            }))
    }

    pub(super) fn providers(&self) -> std::result::Result<AiProviders, AiError> {
        let config = laravel::config();
        let mut notebook = (*config.section::<NotebookConfig>()).clone();
        let mut services = (*config.section::<ServicesConfig>()).clone();
        if let Some(provider) = &self.provider {
            notebook.ai.provider.clone_from(provider);
        }
        if self.keys[0].is_some() {
            services.gemini.key.clone_from(&self.keys[0]);
        }
        if self.keys[1].is_some() {
            services.anthropic.key.clone_from(&self.keys[1]);
        }
        let openai = &mut services.openai_compatible;
        if self.keys[2].is_some() || self.base_url.is_some() {
            openai.key.clone_from(&self.keys[2]);
        }
        if self.model.is_some() || self.base_url.is_some() {
            openai.model.clone_from(&self.model);
            openai.fallback_model = None;
        }
        if let Some(base_url) = &self.base_url {
            openai.base_url.clone_from(base_url);
            let host = host(base_url).unwrap_or_default();
            openai.free_tier = host != "api.openai.com";
            openai.label = if openai.free_tier {
                format!("layanan AI di {host}")
            } else {
                "OpenAI".into()
            };
            openai.image_input = false;
            openai.pdf_input = false;
            openai.structured_output = "json_object".into();
        }
        AiProviders::new(&notebook, &services)
    }

    pub(super) fn processors(&self) -> Result<Processors> {
        self.providers()
            .map(|providers| Processors::from_providers(&providers))
            .map_err(Into::into)
    }

    pub(super) async fn check_endpoint(
        &self,
        client: &AiClient,
    ) -> std::result::Result<(), AiError> {
        if client.provider() == Provider::OpenAi
            && let Some(base_url) = &self.base_url
        {
            let url = Url::parse(base_url)
                .ok()
                .filter(|url| url.scheme() == "https")
                .ok_or(AiError::Misconfigured(ConfigurationProblem::Model))?;
            if !public_endpoint(&url).await {
                return Err(AiError::Misconfigured(ConfigurationProblem::Model));
            }
        }
        Ok(())
    }

    pub(super) async fn generate(
        &self,
        client: &AiClient,
        request: &AiRequest,
    ) -> std::result::Result<AiResult, AiError> {
        self.check_endpoint(client).await?;
        client.generate(request).await
    }

    fn usable(&self, provider: usize, server: &ServicesConfig) -> bool {
        if provider == 2 && self.base_url.is_some() {
            return self.keys[2].is_some() && self.model.is_some();
        }
        server_configured(server, provider)
            || (self.keys[provider].is_some()
                && (provider != 2
                    || (!server.openai_compatible.base_url.is_empty()
                        && (self.model.is_some() || server.openai_compatible.model.is_some()))))
    }

    fn key_source(&self, provider: usize, server: &ServicesConfig) -> &'static str {
        if self.keys[provider].is_some() {
            "own"
        } else if (provider != 2 || self.base_url.is_none()) && server_configured(server, provider)
        {
            "server"
        } else {
            "none"
        }
    }

    async fn state(&self, owner: &str) -> Result<Value> {
        let config = laravel::config();
        let server = config.section::<ServicesConfig>();
        let notebook = config.section::<NotebookConfig>();
        let server_provider = notebook.ai.provider.trim().to_ascii_lowercase();
        let active = self.providers();
        let driver = active
            .as_ref()
            .map_or("unknown", |providers| providers.chat().provider().name());
        let mut providers = json!({});
        for (index, (provider, _, _, _)) in PROVIDERS.iter().enumerate() {
            providers[provider] = json!({
                "has_key": self.keys[index].is_some(),
                "key_preview": self.keys[index].as_deref().map(mask),
                "server_configured": server_configured(server, index),
                "usable": self.usable(index, server),
            });
        }
        providers["openai"]["server_endpoint"] = json!(server_endpoint(server));
        providers["openai"]["base_url"] = json!(self.base_url);
        providers["openai"]["model"] = json!(self.model);
        let effective = index(driver).map_or_else(
            || json!({"provider":"unknown", "label":"Penyedia server tidak dikenali", "key_source":"none", "endpoint":null, "endpoint_host":null, "ready":false}),
            |position| {
                let own = self.base_url.is_some() && driver == "openai";
                json!({"provider":driver, "label":PROVIDERS[position].1,
                    "key_source":self.key_source(position, server),
                    "endpoint": (driver == "openai").then_some(if own {"own"} else {"server"}),
                    "endpoint_host": self.base_url.as_deref().filter(|_| own).and_then(host),
                    "ready": self.usable(position, server)})
            },
        );
        let ingest = active.as_ref().ok().and_then(|ai| {
            let ingest = ai.ingest().provider().name();
            let position = index(ingest)?;
            (ingest != driver).then(|| json!({"provider":ingest, "label":PROVIDERS[position].1, "key_source":self.key_source(position, server)}))
        });
        let consent = match active {
            Ok(ai) => Processors::from_providers(&ai).state(owner).await?,
            Err(_) => {
                let unknown = Processors::unknown();
                json!({"granted":false, "granted_at":null, "withdrawn_at":null,
                    "provider":unknown.label, "free_tier":unknown.free_tier,
                    "consent_key":unknown.key, "processors":unknown.processors, "past_processors":[]})
            }
        };
        Ok(json!({
            "settings": {"provider": self.provider,
                "active_provider": driver,
                "server_provider": server_provider,
                "server_provider_label": index(&server_provider).map(|index| PROVIDERS[index].1),
                "server_ready": index(&server_provider).is_some_and(|index| server_configured(server, index)),
                "effective": effective, "ingest": ingest, "providers": providers,
            },
            "consent": consent,
        }))
    }

    async fn save(&self, owner: &str) -> Result<()> {
        if self.provider.is_none()
            && self.base_url.is_none()
            && self.model.is_none()
            && self.keys.iter().all(Option::is_none)
        {
            return delete(owner).await;
        }
        let encrypted = |index: usize| -> Result<Option<String>> {
            self.keys[index]
                .as_deref()
                .map(crypt::encrypt_string)
                .transpose()
        };
        let now = laravel::now().timestamp();
        db::table(TABLE).upsert(values! {
            "owner_hash": owner, "provider": &self.provider,
            "gemini_api_key": encrypted(0)?, "anthropic_api_key": encrypted(1)?, "openai_api_key": encrypted(2)?,
            "openai_base_url": &self.base_url, "openai_model": &self.model,
            "created_at": now, "updated_at": now,
        }, ["owner_hash"], ["provider", "gemini_api_key", "anthropic_api_key", "openai_api_key", "openai_base_url", "openai_model", "updated_at"]).await?;
        Ok(())
    }
}

fn index(name: &str) -> Option<usize> {
    PROVIDERS
        .iter()
        .position(|(provider, _, _, _)| *provider == name)
}

fn host(value: &str) -> Option<String> {
    Some(Url::parse(value).ok()?.host_str()?.to_owned())
}

fn server_endpoint(server: &ServicesConfig) -> bool {
    !server.openai_compatible.base_url.is_empty() && server.openai_compatible.model.is_some()
}

fn server_configured(server: &ServicesConfig, provider: usize) -> bool {
    match provider {
        0 => server.gemini.key.is_some(),
        1 => server.anthropic.key.is_some(),
        _ => {
            server_endpoint(server)
                && (server.openai_compatible.key.is_some()
                    || host(&server.openai_compatible.base_url).is_some_and(|host| {
                        matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1")
                            || host.ends_with(".localhost")
                            || host.ends_with(".test")
                    }))
        }
    }
}

fn mask(key: &str) -> String {
    let tail = if key.chars().count() > 8 {
        key.chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    } else {
        String::new()
    };
    format!("••••••••{tail}")
}

async fn delete(owner: &str) -> Result<()> {
    db::table(TABLE)
        .filter(col("owner_hash").eq(owner))
        .delete()
        .await?;
    Ok(())
}

fn text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn bool_value(value: &Value) -> Option<bool> {
    value
        .as_bool()
        .or_else(|| match (value.as_i64(), value.as_str()) {
            (Some(1), _) | (_, Some("1")) => Some(true),
            (Some(0), _) | (_, Some("0")) => Some(false),
            _ => None,
        })
}

fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    (a, b, c),
                    (0 | 240..=255, _, _)
                        | (224..=239, _, _)
                        | (100, 64..=127, _)
                        | (192, 0, 0)
                        | (198, 18 | 19, _)
                )
        }
        IpAddr::V6(ip) => {
            let [first, second, _, _, _, _, _, _] = ip.segments();
            (0x2000..0x4000).contains(&first)
                && first != 0x2002
                && !(first == 0x2001 && (second < 0x0200 || second == 0x0db8))
        }
    }
}

async fn public_endpoint(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host == "localhost"
        || [
            "localhost",
            "local",
            "internal",
            "intranet",
            "lan",
            "home",
            "test",
            "invalid",
            "example",
        ]
        .iter()
        .any(|suffix| host.ends_with(&format!(".{suffix}")))
    {
        return false;
    }
    let Ok(addresses) =
        tokio::net::lookup_host((host.as_str(), url.port_or_known_default().unwrap_or(443))).await
    else {
        return false;
    };
    let mut addresses = addresses.peekable();
    addresses.peek().is_some() && addresses.all(|address| public_address(address.ip()))
}

async fn changes(settings: &mut OwnerSettings, input: &Value) -> Vec<(&'static str, &'static str)> {
    let mut errors = Vec::new();
    let provider = text(&input["provider"]);
    if input.get("provider").is_some() {
        if !input["provider"].is_null() && !input["provider"].is_string() {
            errors.push(("provider", "The provider field must be a string."));
        } else if provider.is_some_and(|name| index(name).is_none()) {
            errors.push(("provider", "Pilih penyedia AI yang tersedia: Google Gemini, Anthropic Claude, atau OpenAI-compatible."));
        } else {
            settings.provider = provider.map(str::to_owned);
        }
    }
    for (position, (_, _, field, _)) in PROVIDERS.iter().enumerate() {
        let key = &input[field];
        if !key.is_null() && !key.is_string() {
            errors.push((*field, "API key tidak valid."));
        } else if let Some(key) = text(key) {
            if key.chars().count() > 512 {
                errors.push((*field, "Isian ini terlalu panjang."));
            } else if key.contains(char::is_whitespace) {
                errors.push((*field, "API key tidak boleh berisi spasi."));
            } else {
                settings.keys[position] = Some(key.to_owned());
            }
        }
    }
    for (field, target, max) in [
        ("openai_base_url", &mut settings.base_url, 2048),
        ("openai_model", &mut settings.model, 255),
    ] {
        if let Some(value) = input.get(field) {
            if !value.is_null() && !value.is_string() {
                errors.push((
                    field,
                    if field == "openai_base_url" {
                        "The openai base url field must be a string."
                    } else {
                        "The openai model field must be a string."
                    },
                ));
            } else if let Some(value) = text(value) {
                if value.chars().count() > max {
                    errors.push((field, "Isian ini terlalu panjang."));
                } else if field == "openai_base_url" {
                    match Url::parse(value) {
                        Ok(url) if url.scheme() == "https" => {
                            if public_endpoint(&url).await {
                                *target = Some(value.to_owned());
                            } else {
                                errors.push((field, "Alamat layanan harus HTTPS dan bisa dijangkau dari internet (bukan localhost atau jaringan lokal)."));
                            }
                        }
                        _ => errors.push((field, "Alamat layanan harus berupa URL HTTPS, mis. https://api.openai.com/v1.")),
                    }
                } else if value.contains(char::is_whitespace) {
                    errors.push((field, "Nama model tidak boleh berisi spasi."));
                } else {
                    *target = Some(value.to_owned());
                }
            } else {
                *target = None;
            }
        }
    }
    for (position, (_, _, _, clear)) in PROVIDERS.iter().enumerate() {
        if let Some(value) = input.get(clear) {
            match bool_value(value) {
                Some(true) => settings.keys[position] = None,
                Some(false) => {}
                None => errors.push((*clear, "Pilihan hapus kunci tidak valid.")),
            }
        }
    }
    if errors.is_empty() && settings.base_url.is_some() {
        if settings.keys[2].is_none() {
            errors.push((
                "openai_api_key",
                "Isi API key untuk layanan OpenAI-compatible milikmu.",
            ));
        }
        if settings.model.is_none() {
            errors.push((
                "openai_model",
                "Isi nama model untuk layanan OpenAI-compatible milikmu.",
            ));
        }
    }
    errors
}

pub(crate) async fn show(request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        Ok(status(
            200,
            "AI settings retrieved",
            Some(OwnerSettings::load(&owner).await?.state(&owner).await?),
        ))
    }
    .await;
    finish(result, "Gagal memuat pengaturan AI")
}

pub(crate) async fn update(mut request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        let mut settings = OwnerSettings::load(&owner).await?;
        request.load_input().await?;
        let input: Value = request.parse()?;
        let errors = changes(&mut settings, &input).await;
        if !errors.is_empty() {
            return Ok(invalid(&errors));
        }
        if settings.base_url.is_none()
            && let Some(provider) = settings.provider.as_deref().and_then(index)
            && !settings.usable(provider, laravel::config().section::<ServicesConfig>())
        {
            return Ok(invalid(&[("provider", &format!("Server WeCIC belum punya API key {}. Isi API key milikmu dulu untuk memakai penyedia ini.", PROVIDERS[provider].1))]));
        }
        settings.save(&owner).await?;
        let state = settings.state(&owner).await?;
        let message = if state["consent"]["granted"] == true {
            "Pengaturan AI disimpan.".to_owned()
        } else {
            format!("Pengaturan AI disimpan. Notebook kini memakai {}; setujui dulu pengirimannya sebelum memakai AI.", state["consent"]["provider"].as_str().unwrap_or_default())
        };
        Ok(status(200, message, Some(state)))
    }.await;
    finish(result, "Gagal menyimpan pengaturan AI")
}

pub(crate) async fn destroy(request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        delete(&owner).await?;
        Ok(status(
            200,
            "Pengaturan AI milikmu dihapus. Notebook kembali memakai pengaturan server WeCIC.",
            Some(OwnerSettings::default().state(&owner).await?),
        ))
    }
    .await;
    finish(result, "Gagal menghapus pengaturan AI")
}
