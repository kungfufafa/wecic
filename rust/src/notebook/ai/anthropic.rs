use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::*;

pub(super) fn capabilities(config: &AnthropicConfig) -> Capabilities {
    Capabilities {
        pdf_input: true,
        image_input: true,
        structured_output: StructuredOutput::JsonSchema,
        max_output_tokens: if config.max_output_tokens == 0 {
            128_000
        } else {
            config.max_output_tokens.min(128_000)
        },
        max_inline_bytes: MAX_INLINE_BYTES,
        max_image_bytes: Some(3_932_160),
    }
}

pub(super) fn payload(
    request: &AiRequest,
    config: &AnthropicConfig,
    capabilities: Capabilities,
) -> Value {
    let mut turns: Vec<(Role, Vec<Value>)> = Vec::new();
    for message in &request.messages {
        let role = message.role;
        if turns.is_empty() && role == Role::Assistant {
            continue;
        }
        let blocks: Vec<_> = message.parts.iter().filter_map(|part| match part {
            Part::Text(text) if !text.trim().is_empty() => Some(json!({"type": "text", "text": text})),
            Part::File { mime, bytes } if role == Role::User => {
                let (kind, mime) = if is_image(mime) { ("image", mime.as_str()) } else { ("document", "application/pdf") };
                Some(json!({"type": kind, "source": {"type": "base64", "media_type": mime, "data": STANDARD.encode(bytes)}}))
            }
            _ => None,
        }).collect();
        if blocks.is_empty() {
            continue;
        }
        if let Some((last, content)) = turns.last_mut()
            && *last == role
        {
            content.extend(blocks);
        } else {
            turns.push((role, blocks));
        }
    }
    if turns
        .last()
        .is_some_and(|(role, _)| *role == Role::Assistant)
    {
        turns.pop();
    }
    let mut payload = json!({
        "max_tokens": capabilities.max_output_tokens.min(request.max_output_tokens.unwrap_or(8192).saturating_add(config.thinking_headroom.unwrap_or(8192))),
        "messages": turns.into_iter().map(|(role, blocks)| json!({"role": role.name(), "content": blocks})).collect::<Vec<_>>()
    });
    if let Some(system) = &request.system {
        payload["system"] = json!(system);
    }
    let mut output = Map::new();
    if let Some(schema) = &request.json_schema {
        output.insert("format".into(), json!({"type": "json_schema", "schema": schema_dialect(schema.clone(), &["minItems", "maxItems"], false)}));
    }
    if let Some(effort) = config.effort.as_deref().and_then(non_empty) {
        output.insert("effort".into(), json!(effort));
    }
    if !output.is_empty() {
        payload["output_config"] = Value::Object(output);
    }
    payload
}

pub(super) fn configuration_problem(status: u16, body: &Value) -> Option<ConfigurationProblem> {
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^model\b|\bmodel\b[^\n]{0,120}?\b(not found|does not exist|not supported|is not available|no longer available|deprecated|retired|invalid)\b|\beffort\b|\bmax_tokens\b:?\s*\d+\s*>\s*\d+").unwrap()
    });
    match status {
        402 => Some(ConfigurationProblem::Key),
        400 if MODEL.is_match(field_text(&body["error"]["message"])) => {
            Some(ConfigurationProblem::Model)
        }
        _ => None,
    }
}

pub(super) fn parse(body: &Value, model: &str) -> Result<AiResult, AiError> {
    let reason = body["stop_reason"].as_str();
    let usage = &body["usage"];
    let stop = match reason {
        Some("max_tokens") => Stop::Length,
        Some("refusal") => Stop::Blocked,
        _ => Stop::End,
    };
    finish(AiResult {
        text: entries(&body["content"])
            .filter(|block| block["type"] == "text")
            .map(|block| field_text(&block["text"]))
            .collect(),
        finish_reason: reason.map(str::to_owned),
        model: model.into(),
        truncated: stop == Stop::Length,
        thoughts_tokens: None,
        output_tokens: usage["output_tokens"].as_u64(),
        input_tokens: usage["input_tokens"].as_u64(),
        stop,
    })
}
