use std::collections::BTreeSet;

use laravel::db;
use serde_json::{Value, json};

use crate::notebook::ai::{AiProviders, Provider};

pub(super) async fn past_processors(consent_key: &str) -> Vec<String> {
    if consent_key == "unknown" {
        return Vec::new();
    }
    let Ok(keys) = db::table("notebook_ai_consents")
        .distinct()
        .pluck::<Option<String>>("provider")
        .await
    else {
        return Vec::new();
    };
    let current = recipients(consent_key).collect::<BTreeSet<_>>();
    let historical = keys
        .iter()
        .flat_map(|key| {
            recipients(
                key.as_deref()
                    .filter(|key| !key.is_empty())
                    .unwrap_or("gemini:free"),
            )
        })
        .filter(|recipient| !current.contains(recipient))
        .collect::<BTreeSet<_>>();
    historical
        .into_iter()
        .map(recipient_label)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn recipients(key: &str) -> impl Iterator<Item = &str> {
    key.split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| part.strip_suffix(":free").unwrap_or(part))
}

fn recipient_label(recipient: &str) -> String {
    let (driver, host) = recipient.split_once('@').unwrap_or((recipient, ""));
    match (driver, host) {
        ("openai", "" | "api.openai.com") => "OpenAI".into(),
        ("openai", host) => format!("layanan AI di {host}"),
        ("gemini" | "anthropic", host) => {
            let label = if driver == "gemini" {
                "Google Gemini"
            } else {
                "Anthropic Claude"
            };
            if host.is_empty() {
                label.into()
            } else {
                format!("{label} (lewat {host})")
            }
        }
        _ => recipient.into(),
    }
}

pub(super) fn context() -> Value {
    let config = laravel::config();
    let Ok(providers) = AiProviders::new(config.section(), config.section()) else {
        return json!({
            "driver": "unknown", "label": "penyedia AI", "label_en": "the AI provider",
            "consent_key": "unknown", "processors": [{"driver": "unknown", "label": "penyedia AI", "free_tier": true}],
            "past_processors": [], "key_setting": "NOTEBOOK_AI_PROVIDER",
            "model_settings": ["NOTEBOOK_AI_PROVIDER"], "own_settings": false,
        });
    };
    let chat = providers.chat();
    let ingest = providers.ingest();
    let mut active = vec![chat];
    if ingest.provider() != chat.provider() {
        active.push(ingest);
    }
    let labels = active
        .iter()
        .map(|client| client.label())
        .collect::<Vec<_>>();
    let consent_key = active
        .iter()
        .map(|client| {
            let mut recipient = client.recipient();
            if client.free_tier() {
                recipient.push_str(":free");
            }
            recipient
        })
        .collect::<Vec<_>>()
        .join("+");
    let processors = active.iter().map(|client| json!({
        "driver": client.provider().name(), "label": client.label(), "free_tier": client.free_tier(),
    })).collect::<Vec<_>>();
    let (key_setting, model_settings): (_, &[_]) = match chat.provider() {
        Provider::Gemini => (
            "GEMINI_API_KEY",
            &[
                "GEMINI_MODEL",
                "GEMINI_FALLBACK_MODEL",
                "NOTEBOOK_THINKING_BUDGET",
            ],
        ),
        Provider::Anthropic => (
            "ANTHROPIC_API_KEY",
            &[
                "ANTHROPIC_MODEL",
                "ANTHROPIC_FALLBACK_MODEL",
                "ANTHROPIC_MAX_OUTPUT_TOKENS",
                "ANTHROPIC_EFFORT",
            ],
        ),
        Provider::OpenAi => (
            "OPENAI_COMPATIBLE_API_KEY",
            &[
                "OPENAI_COMPATIBLE_MODEL",
                "OPENAI_COMPATIBLE_FALLBACK_MODEL",
                "OPENAI_COMPATIBLE_BASE_URL",
                "OPENAI_COMPATIBLE_TOKEN_PARAM",
                "OPENAI_COMPATIBLE_STRUCTURED_OUTPUT",
            ],
        ),
    };
    json!({
        "driver": chat.provider().name(),
        "label": labels.join(" dan "),
        "label_en": labels.join(" and "),
        "consent_key": consent_key,
        "processors": processors,
        "past_processors": [],
        "key_setting": key_setting,
        "model_settings": model_settings,
        "own_settings": false,
    })
}
