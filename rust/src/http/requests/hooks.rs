use super::validation::{alias, filled, get, portal_form_values, route_value};
use super::{FormErrors, Input, RequestContext, Uploads};
use serde_json::{Value, json};

pub(super) fn unique<T: Clone + Eq + std::hash::Hash>(values: &[T]) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    values
        .iter()
        .filter(|value| seen.insert(*value))
        .cloned()
        .collect()
}

pub(super) fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Supply these exceptions to Laravel's global TrimStrings middleware when
/// wiring the password-change endpoint; middleware runs before FromRequest.
pub const fn portal_password_trim_exceptions() -> [&'static str; 8] {
    [
        "new_password",
        "new_password_confirmation",
        "old_password",
        "passwordold",
        "konfirm",
        "data.passwordold",
        "data.password",
        "data.konfirm",
    ]
}

pub(super) fn prepare_route_id(input: &mut Input, context: &RequestContext<'_>) {
    route_value(input, "id", context);
}

pub(super) fn prepare_download(input: &mut Input, _: &RequestContext<'_>) {
    alias(input, "path", &["url"]);
    alias(input, "name", &["filename"]);
}

pub(super) fn prepare_password(input: &mut Input, _: &RequestContext<'_>) {
    alias(
        input,
        "current_password",
        &["old_password", "passwordold", "data.passwordold"],
    );
    alias(input, "new_password", &["password", "data.password"]);
    alias(
        input,
        "new_password_confirmation",
        &["password_confirmation", "konfirm", "data.konfirm"],
    );
}

pub(super) fn prepare_assignment_delete(input: &mut Input, _: &RequestContext<'_>) {
    alias(input, "id", &["submission_id"]);
    alias(input, "idx", &["discussion_id"]);
    alias(input, "pertemuan", &["meeting_number"]);
}

pub(super) fn prepare_assignment_upload(input: &mut Input, _: &RequestContext<'_>) {
    alias(input, "courses_id", &["course_id"]);
    alias(input, "meeting_id", &[]);
    alias(input, "id", &["discussion_id"]);
    alias(input, "pertemuan", &["meeting_number"]);
    portal_form_values(input);
}

pub(super) fn prepare_attendance(input: &mut Input, _: &RequestContext<'_>) {
    alias(input, "courseid", &["course_id"]);
    alias(input, "modulesid", &["discussion_id", "id"]);
    alias(input, "pertemuan", &["meeting_number"]);
    alias(input, "kode", &["form_values.kode"]);
    if let Some(Value::String(code)) = input.get_mut("kode") {
        *code = code.trim().to_owned();
        if code.bytes().all(|c| c.is_ascii_hexdigit()) {
            code.make_ascii_lowercase();
        }
    }
    if !input
        .get("form_values")
        .is_some_and(|value| value.is_array() || value.is_object())
    {
        input.insert("form_values".into(), Value::Object(Input::new()));
    }
}

pub(super) fn prepare_exam_upload(input: &mut Input, _: &RequestContext<'_>) {
    alias(input, "id", &[]);
    portal_form_values(input);
}

pub(super) fn prepare_flow(input: &mut Input, _: &RequestContext<'_>) {
    alias(input, "id", &["discussion_id"]);
    alias(input, "course_id", &["courseid"]);
    alias(input, "courses_id", &["course_id"]);
    alias(input, "pertemuan", &["meeting_number"]);
}

pub(super) fn prepare_meeting(input: &mut Input, context: &RequestContext<'_>) {
    route_value(input, "meeting_id", context);
    alias(input, "courses_id", &["course_id"]);
}

pub(super) fn after_attendance(
    input: &Input,
    _: &Uploads,
    _: &RequestContext<'_>,
    errors: &mut FormErrors,
) {
    let direct = filled(input.get("courseid")) && filled(input.get("modulesid"));
    let shortcut = input
        .get("shortcut_context")
        .is_some_and(|value| value.is_array() || value.is_object());
    if !direct && !shortcut {
        errors.push(
            "courseid",
            "Parameter courseid/modulesid atau shortcut_context wajib diisi.",
        );
    }
}

pub(super) fn after_assignment_upload(
    input: &Input,
    _: &Uploads,
    _: &RequestContext<'_>,
    errors: &mut FormErrors,
) {
    let id = filled(input.get("id"));
    let meeting = filled(input.get("meeting_id"));
    let number = filled(input.get("pertemuan"));
    if !meeting {
        if !id {
            errors.push("id", "Parameter id atau meeting_id wajib diisi.");
        }
        if !number {
            errors.push(
                "pertemuan",
                "Parameter pertemuan wajib diisi jika meeting_id tidak dikirim.",
            );
        }
    }
}

pub(super) fn after_source_upload(
    input: &Input,
    uploads: &Uploads,
    context: &RequestContext<'_>,
    errors: &mut FormErrors,
) {
    if errors.is_empty()
        && get(input, "type").and_then(Value::as_str) == Some("upload")
        && let Some(file) = uploads.get("file")
        && matches!(
            super::mime::guess(file),
            Some("application/pdf" | "image/png" | "image/jpeg")
        )
    {
        match context.validate_notebook_upload {
            Some(validate) => {
                if let Some(message) = validate(file) {
                    errors.push("file", message);
                }
            }
            None => errors.push("file", "Berkas gagal diunggah."),
        }
    }
}

#[derive(Default)]
pub struct NotebookAiSettingsContext<'a> {
    pub saved_provider: Option<&'a str>,
    pub saved_openai_base_url: Option<&'a str>,
    pub saved_openai_model: Option<&'a str>,
    pub saved_key_providers: &'a [&'a str],
    pub server_configured_providers: &'a [&'a str],
    pub server_openai_has_base_url: bool,
    pub server_openai_has_model: bool,
}

pub(super) fn after_ai_settings(
    input: &Input,
    _: &Uploads,
    context: &RequestContext<'_>,
    errors: &mut FormErrors,
) {
    if !errors.is_empty() {
        return;
    }
    let ai = &context.ai_settings;
    let value = |field, saved| input.get(field).map_or(saved, Value::as_str);
    let has_key = |provider| {
        let key = format!("{provider}_api_key");
        if input.get(&format!("clear_{key}")).is_some_and(|value| {
            *value == json!(true) || *value == json!(1) || *value == json!("1")
        }) {
            return false;
        }
        input
            .get(&key)
            .and_then(Value::as_str)
            .is_some_and(|key| !key.trim().is_empty())
            || ai.saved_key_providers.contains(&provider)
    };
    if value("openai_base_url", ai.saved_openai_base_url).is_some_and(|url| !url.trim().is_empty())
    {
        if !has_key("openai") {
            errors.push(
                "openai_api_key",
                "Isi API key untuk layanan OpenAI-compatible milikmu.",
            );
        }
        if value("openai_model", ai.saved_openai_model).is_none_or(|model| model.trim().is_empty())
        {
            errors.push(
                "openai_model",
                "Isi nama model untuk layanan OpenAI-compatible milikmu.",
            );
        }
        return;
    }
    let usable = |provider| {
        ai.server_configured_providers.contains(&provider)
            || (has_key(provider)
                && (provider != "openai"
                    || (ai.server_openai_has_base_url
                        && (ai.server_openai_has_model
                            || value("openai_model", ai.saved_openai_model)
                                .is_some_and(|name| !name.trim().is_empty())))))
    };
    if let Some(provider) = value("provider", ai.saved_provider)
        && !usable(provider)
    {
        let label = match provider {
            "gemini" => "Google Gemini",
            "anthropic" => "Anthropic Claude",
            "openai" => "OpenAI-compatible",
            _ => return,
        };
        errors.push("provider", format!("Server WeCIC belum punya API key {label}. Isi API key milikmu dulu untuk memakai penyedia ini."));
    }
}

pub(super) fn parameter_error(errors: &FormErrors, context: &RequestContext<'_>) -> Value {
    json!({
        "status": "error",
        "message": "Parameter validation failed",
        "validation_result": {
            "valid": false,
            "errors": errors.errors,
            "provided_params": {
                "id": context.query.get("id"),
                "dosen_id": context.query.get("dosen_id"),
                "course_id": context.query.get("course_id"),
            },
        },
        "debug_info": {
            "suggestion": "Check parameter mapping and keep names identical to the upstream portal URL.",
            "help_url": "/api/support/parameter-help",
            "example_url": "/api/support/validate-parameters?id=2265&dosen_id=5240&course_id=8810",
        },
    })
}

pub(super) fn refresh_error(errors: &FormErrors) -> Value {
    if errors.status() == 403 {
        return json!({"message": errors.message()});
    }
    let extra = errors
        .errors
        .values()
        .map(Vec::len)
        .sum::<usize>()
        .saturating_sub(1);
    let message = match extra {
        0 => errors.message().to_owned(),
        1 => format!("{} (and 1 more error)", errors.message()),
        _ => format!("{} (and {extra} more errors)", errors.message()),
    };
    json!({"message": message, "errors": errors.errors})
}

#[laravel::input]
pub struct NotebookStudioOptions {
    pub count: Option<i64>,
    pub difficulty: Option<String>,
}

#[laravel::input]
pub struct NotebookStudioPractice {
    pub message_id: Option<i64>,
    pub missed: Option<Vec<i64>>,
}

#[laravel::input]
pub struct NotebookMessagePractice {
    pub score: Option<i64>,
    pub total: Option<i64>,
    pub missed: Option<Vec<i64>>,
    pub choices: Option<Vec<Option<i64>>>,
    pub flagged: Option<Vec<i64>>,
}

#[laravel::input]
pub struct AttendanceShortcutContext {
    pub class_id: Option<i64>,
    pub dosen_id: Option<i64>,
    pub course_id: Option<i64>,
}
