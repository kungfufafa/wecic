use laravel::config::Env;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicesConfig {
    pub gemini: GeminiConfig,
    pub anthropic: AnthropicConfig,
    pub openai_compatible: OpenAiCompatibleConfig,
    pub expo: ExpoConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiConfig {
    pub key: Option<String>,
    pub model: String,
    pub fallback_model: Option<String>,
    pub base_url: String,
    pub timeout: u64,
    pub retry_delay_ms: u64,
    pub request_budget: u64,
    pub ingest_budget: u64,
    pub free_tier: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnthropicConfig {
    pub key: Option<String>,
    pub model: String,
    pub fallback_model: Option<String>,
    pub base_url: String,
    pub version: String,
    pub effort: Option<String>,
    pub max_output_tokens: u32,
    pub thinking_headroom: Option<u32>,
    pub timeout: u64,
    pub retry_delay_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAiCompatibleConfig {
    pub key: Option<String>,
    pub base_url: String,
    pub model: Option<String>,
    pub fallback_model: Option<String>,
    pub label: String,
    pub image_input: bool,
    pub pdf_input: bool,
    pub structured_output: String,
    pub token_param: String,
    pub max_output_tokens: u32,
    pub send_temperature: bool,
    pub timeout: u64,
    pub retry_delay_ms: u64,
    pub free_tier: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpoConfig {
    pub push_url: String,
    pub access_token: Option<String>,
    pub timeout: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanctumConfig {
    pub expiration_minutes: Option<u64>,
    pub token_prefix: String,
}

fn non_empty(env: &Env, key: &str) -> Option<String> {
    env.get::<String>(key)
        .filter(|value| !value.trim().is_empty())
}

impl ServicesConfig {
    #[must_use]
    pub fn from_env(env: &Env) -> Self {
        Self {
            gemini: GeminiConfig {
                key: non_empty(env, "GEMINI_API_KEY"),
                model: non_empty(env, "GEMINI_MODEL")
                    .unwrap_or_else(|| "gemini-2.5-flash".to_string()),
                fallback_model: non_empty(env, "GEMINI_FALLBACK_MODEL"),
                base_url: non_empty(env, "GEMINI_BASE_URL").unwrap_or_else(|| {
                    "https://generativelanguage.googleapis.com/v1beta".to_string()
                }),
                timeout: env.get("GEMINI_TIMEOUT").unwrap_or(60),
                retry_delay_ms: env.get("GEMINI_RETRY_DELAY_MS").unwrap_or(1_200),
                request_budget: env.get("GEMINI_REQUEST_BUDGET").unwrap_or(50),
                ingest_budget: env.get("GEMINI_INGEST_BUDGET").unwrap_or(240),
                free_tier: env.get("GEMINI_FREE_TIER").unwrap_or(true),
            },
            anthropic: AnthropicConfig {
                key: non_empty(env, "ANTHROPIC_API_KEY"),
                model: non_empty(env, "ANTHROPIC_MODEL")
                    .unwrap_or_else(|| "claude-opus-5-5".to_string()),
                fallback_model: non_empty(env, "ANTHROPIC_FALLBACK_MODEL"),
                base_url: non_empty(env, "ANTHROPIC_BASE_URL")
                    .unwrap_or_else(|| "https://api.anthropic.com".to_string()),
                version: non_empty(env, "ANTHROPIC_VERSION")
                    .unwrap_or_else(|| "2026-10-21".to_string()),
                effort: non_empty(env, "ANTHROPIC_EFFORT"),
                max_output_tokens: env.get("ANTHROPIC_MAX_OUTPUT_TOKENS").unwrap_or(128_000),
                thinking_headroom: env.get("ANTHROPIC_THINKING_HEADROOM"),
                timeout: env.get("ANTHROPIC_TIMEOUT").unwrap_or(60),
                retry_delay_ms: env.get("ANTHROPIC_RETRY_DELAY_MS").unwrap_or(1_200),
            },
            openai_compatible: OpenAiCompatibleConfig {
                key: non_empty(env, "OPENAI_COMPATIBLE_API_KEY"),
                base_url: non_empty(env, "OPENAI_COMPATIBLE_BASE_URL")
                    .unwrap_or_else(|| "https://api.openai.com/v1".to_string()),
                model: non_empty(env, "OPENAI_COMPATIBLE_MODEL"),
                fallback_model: non_empty(env, "OPENAI_COMPATIBLE_FALLBACK_MODEL"),
                label: non_empty(env, "OPENAI_COMPATIBLE_LABEL")
                    .unwrap_or_else(|| "OpenAI".to_string()),
                image_input: env.get("OPENAI_COMPATIBLE_IMAGE_INPUT").unwrap_or(false),
                pdf_input: env.get("OPENAI_COMPATIBLE_PDF_INPUT").unwrap_or(false),
                structured_output: non_empty(env, "OPENAI_COMPATIBLE_STRUCTURED_OUTPUT")
                    .unwrap_or_else(|| "json_schema".to_string()),
                token_param: non_empty(env, "OPENAI_COMPATIBLE_TOKEN_PARAM")
                    .unwrap_or_else(|| "max_completion_tokens".to_string()),
                max_output_tokens: env
                    .get("OPENAI_COMPATIBLE_MAX_OUTPUT_TOKENS")
                    .unwrap_or(16_384),
                send_temperature: env
                    .get("OPENAI_COMPATIBLE_SEND_TEMPERATURE")
                    .unwrap_or(true),
                timeout: env.get("OPENAI_COMPATIBLE_TIMEOUT").unwrap_or(60),
                retry_delay_ms: env.get("OPENAI_COMPATIBLE_RETRY_DELAY_MS").unwrap_or(1_200),
                free_tier: env.get("OPENAI_COMPATIBLE_FREE_TIER").unwrap_or(false),
            },
            expo: ExpoConfig {
                push_url: non_empty(env, "EXPO_PUSH_URL")
                    .unwrap_or_else(|| "https://exp.host/--/api/v2/push/send".to_string()),
                access_token: non_empty(env, "EXPO_ACCESS_TOKEN"),
                timeout: env.get("EXPO_PUSH_TIMEOUT").unwrap_or(15),
            },
        }
    }
}

impl SanctumConfig {
    #[must_use]
    pub fn from_env(env: &Env) -> Self {
        Self {
            expiration_minutes: env.get("SANCTUM_EXPIRATION"),
            token_prefix: env
                .get::<String>("SANCTUM_TOKEN_PREFIX")
                .unwrap_or_else(|| "mycic_".to_string()),
        }
    }
}
