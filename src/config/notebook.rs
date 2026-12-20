use laravel::config::Env;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotebookConfig {
    pub enabled: bool,
    pub ai: NotebookAiConfig,
    pub thinking_budget: Option<i64>,
    pub course_notebooks: CourseNotebooksConfig,
    pub limits: NotebookLimitsConfig,
    pub uploads: NotebookUploadsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotebookAiConfig {
    pub provider: String,
    pub ingest_provider: Option<String>,
    pub request_budget: Option<u64>,
    pub ingest_budget: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CourseNotebooksConfig {
    pub enabled: bool,
    pub auto_add_opened_meetings: bool,
    pub max_meetings_per_sync: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotebookLimitsConfig {
    pub daily_requests: u32,
    pub daily_source_reads: u32,
    pub reserved_source_reads: u32,
    pub queued_readings: u32,
    pub max_notebooks: usize,
    pub max_sources: usize,
    pub max_course_sources: usize,
    pub max_upload_kb: u64,
    pub max_text_chars: usize,
    pub max_notes: usize,
    pub max_review_cards: usize,
    pub review_new_per_day: usize,
    pub context_chars: usize,
    pub chunk_chars: usize,
    pub history_messages: usize,
    pub tutor_history_messages: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotebookUploadsConfig {
    pub disk: String,
    pub mimes: Vec<String>,
    pub pdf_text_layer: bool,
    pub max_unzipped_bytes: u64,
}

fn non_empty(env: &Env, key: &str) -> Option<String> {
    env.get::<String>(key)
        .filter(|value| !value.trim().is_empty())
}

impl NotebookConfig {
    #[must_use]
    pub fn from_env(env: &Env) -> Self {
        Self {
            enabled: env.get("NOTEBOOK_ENABLED").unwrap_or(true),
            ai: NotebookAiConfig {
                provider: non_empty(env, "NOTEBOOK_AI_PROVIDER")
                    .unwrap_or_else(|| "gemini".to_string()),
                ingest_provider: non_empty(env, "NOTEBOOK_AI_INGEST_PROVIDER"),
                request_budget: env.get("NOTEBOOK_AI_REQUEST_BUDGET"),
                ingest_budget: env.get("NOTEBOOK_AI_INGEST_BUDGET"),
            },
            thinking_budget: env.get("NOTEBOOK_THINKING_BUDGET"),
            course_notebooks: CourseNotebooksConfig {
                enabled: env.get("NOTEBOOK_COURSE_NOTEBOOKS").unwrap_or(true),
                auto_add_opened_meetings: env.get("NOTEBOOK_AUTO_ADD_MEETINGS").unwrap_or(true),
                max_meetings_per_sync: env.get("NOTEBOOK_MAX_MEETINGS_PER_SYNC").unwrap_or(20),
            },
            limits: NotebookLimitsConfig {
                daily_requests: env.get("NOTEBOOK_DAILY_REQUESTS").unwrap_or(60),
                daily_source_reads: env.get("NOTEBOOK_DAILY_SOURCE_READS").unwrap_or(60),
                reserved_source_reads: env.get("NOTEBOOK_RESERVED_SOURCE_READS").unwrap_or(10),
                queued_readings: env.get("NOTEBOOK_QUEUED_READINGS").unwrap_or(4),
                max_notebooks: env.get("NOTEBOOK_MAX_NOTEBOOKS").unwrap_or(50),
                max_sources: env.get("NOTEBOOK_MAX_SOURCES").unwrap_or(30),
                max_course_sources: env.get("NOTEBOOK_MAX_COURSE_SOURCES").unwrap_or(80),
                max_upload_kb: env.get("NOTEBOOK_MAX_UPLOAD_KB").unwrap_or(20_480),
                max_text_chars: 200_000,
                max_notes: 200,
                max_review_cards: 1_000,
                review_new_per_day: 20,
                context_chars: env.get("NOTEBOOK_CONTEXT_CHARS").unwrap_or(300_000),
                chunk_chars: 1_800,
                history_messages: 8,
                tutor_history_messages: env.get("NOTEBOOK_TUTOR_HISTORY_MESSAGES").unwrap_or(12),
            },
            uploads: NotebookUploadsConfig {
                disk: non_empty(env, "NOTEBOOK_UPLOAD_DISK").unwrap_or_else(|| "local".to_string()),
                mimes: ["pdf", "docx", "pptx", "txt", "md", "png", "jpg", "jpeg"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                pdf_text_layer: env.get("NOTEBOOK_PDF_TEXT_LAYER").unwrap_or(true),
                max_unzipped_bytes: env
                    .get("NOTEBOOK_MAX_UNZIPPED_BYTES")
                    .unwrap_or(50 * 1024 * 1024),
            },
        }
    }
}
