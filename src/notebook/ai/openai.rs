use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};

use super::*;

pub(super) fn keyless_host(base: &str) -> bool {
    Url::parse(base).ok().is_some_and(|url| {
        url.host_str().is_some_and(|host| {
            matches!(host, "localhost" | "127.0.0.1" | "[::1]")
                || host.ends_with(".localhost")
                || host.ends_with(".test")
        })
    })
}

pub(super) fn capabilities(config: &OpenAiCompatibleConfig) -> Capabilities {
    Capabilities {
        pdf_input: config.pdf_input,
        image_input: config.image_input,
        structured_output: match config.structured_output.as_str() {
            "json_object" => StructuredOutput::JsonObject,
            "none" => StructuredOutput::None,
            _ => StructuredOutput::JsonSchema,
        },
        max_output_tokens: config.max_output_tokens.max(256),
        max_inline_bytes: MAX_INLINE_BYTES,
        max_image_bytes: None,
    }
}

pub(super) fn token_parameter(config: &OpenAiCompatibleConfig) -> &'static str {
    if config.token_param == "max_tokens" {
        "max_tokens"
    } else {
        "max_completion_tokens"
    }
}

pub(super) fn payload(
    request: &AiRequest,
    config: &OpenAiCompatibleConfig,
    capabilities: Capabilities,
) -> Value {
    let mut system = request.system.clone().unwrap_or_default();
    let mut payload = json!({});
    if let Some(schema) = &request.json_schema {
        match capabilities.structured_output {
            StructuredOutput::JsonSchema => {
                payload["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "notebook_output", "strict": true, "schema": schema}});
            }
            mode => {
                system = format!("{}\n\nJawab hanya dengan satu objek JSON (tanpa teks lain dan tanpa blok kode) yang mengikuti JSON Schema ini:\n{schema}", system).trim().into();
                if mode == StructuredOutput::JsonObject {
                    payload["response_format"] = json!({"type": "json_object"});
                }
            }
        }
    }
    let mut messages = Vec::new();
    if !system.is_empty() {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.extend(request.messages.iter().map(message));
    payload["messages"] = json!(messages);
    if let Some(limit) = request.max_output_tokens {
        payload[token_parameter(config)] = json!(capabilities.max_output_tokens.min(limit));
    }
    if config.send_temperature
        && let Some(temperature) = request.temperature
    {
        payload["temperature"] = json!(temperature);
    }
    payload
}

fn message(message: &Message) -> Value {
    let content = if message.role == Role::User
        && message
            .parts
            .iter()
            .any(|part| matches!(part, Part::File { .. }))
    {
        json!(message.parts.iter().map(|part| match part {
            Part::Text(text) => json!({"type": "text", "text": text}),
            Part::File { mime, bytes } if is_image(mime) => json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{}", STANDARD.encode(bytes))}}),
            Part::File { bytes, .. } => json!({"type": "file", "file": {"filename": "dokumen.pdf", "file_data": format!("data:application/pdf;base64,{}", STANDARD.encode(bytes))}}),
        }).collect::<Vec<_>>())
    } else {
        json!(
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(text.as_str()),
                    Part::File { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        )
    };
    json!({"role": message.role.name(), "content": content})
}

pub(super) fn configuration_problem(status: u16, body: &Value) -> Option<ConfigurationProblem> {
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bmodel\b[^\n]{0,120}?\b(not found|does not exist|unknown|is not available|no longer available|not available|deprecated|decommissioned|invalid model)\b|\b(unknown|invalid|nonexistent) model\b").unwrap()
    });
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)context (length|window)|maximum context|too many tokens|\btokens?\b|unsupported (value|parameter)|does not support|not supported with this model").unwrap()
    });
    let error = &body["error"];
    let code = error["code"].as_str();
    if code == Some("model_not_found") {
        return Some(ConfigurationProblem::Model);
    }
    let message = error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .unwrap_or_else(|| field_text(&body["detail"]));
    (status == 400
        && !matches!(
            code,
            Some(
                "context_length_exceeded"
                    | "unsupported_parameter"
                    | "unsupported_value"
                    | "string_above_max_length"
            )
        )
        && !REQUEST.is_match(message)
        && MODEL.is_match(message))
    .then_some(ConfigurationProblem::Model)
}

pub(super) fn parse(body: &Value, model: &str) -> Result<AiResult, AiError> {
    let choice = &body["choices"][0];
    let message = &choice["message"];
    let content = &message["content"];
    let reason = choice["finish_reason"].as_str();
    let usage = &body["usage"];
    let truncated = reason == Some("length");
    let blocked =
        reason == Some("content_filter") || non_empty(field_text(&message["refusal"])).is_some();
    finish(AiResult {
        text: content.as_str().map(str::to_owned).unwrap_or_else(|| {
            entries(content)
                .map(|part| field_text(&part["text"]))
                .collect()
        }),
        finish_reason: reason.map(str::to_owned),
        model: model.into(),
        truncated,
        thoughts_tokens: usage["completion_tokens_details"]["reasoning_tokens"].as_u64(),
        output_tokens: usage["completion_tokens"].as_u64(),
        input_tokens: usage["prompt_tokens"].as_u64(),
        stop: if blocked {
            Stop::Blocked
        } else if truncated {
            Stop::Length
        } else {
            Stop::End
        },
    })
}
