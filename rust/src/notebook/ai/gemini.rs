use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Map, Value, json};

use super::*;

const MAX_OUTPUT: u32 = 65536;

pub(super) fn capabilities() -> Capabilities {
    Capabilities {
        pdf_input: true,
        image_input: true,
        structured_output: StructuredOutput::JsonSchema,
        max_output_tokens: MAX_OUTPUT,
        max_inline_bytes: MAX_INLINE_BYTES,
        max_image_bytes: None,
    }
}

pub(super) fn payload(request: &AiRequest, budget: Option<i64>) -> Value {
    let mut payload = json!({
        "contents": request.messages.iter().map(|message| json!({
            "role": if message.role == Role::Assistant { "model" } else { "user" },
            "parts": message.parts.iter().map(|part| match part {
                Part::Text(text) => json!({"text": text}),
                Part::File { mime, bytes } => json!({"inlineData": {"mimeType": mime, "data": STANDARD.encode(bytes)}}),
            }).collect::<Vec<_>>()
        })).collect::<Vec<_>>()
    });
    let mut generation = Map::new();
    if let Some(system) = &request.system {
        payload["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    if let Some(limit) = request.max_output_tokens {
        let limit = match budget {
            Some(budget) if budget > 0 => {
                (i64::from(limit).saturating_add(budget)).min(i64::from(MAX_OUTPUT)) as u32
            }
            _ => limit,
        };
        generation.insert("maxOutputTokens".into(), json!(limit));
    }
    if let Some(budget) = budget {
        generation.insert("thinkingConfig".into(), json!({"thinkingBudget": budget}));
    }
    if let Some(temperature) = request.temperature {
        generation.insert("temperature".into(), json!(temperature));
    }
    if let Some(schema) = &request.json_schema {
        generation.insert("responseMimeType".into(), json!("application/json"));
        generation.insert(
            "responseSchema".into(),
            schema_dialect(schema.clone(), &["additionalProperties"], true),
        );
    }
    if !generation.is_empty() {
        payload["generationConfig"] = Value::Object(generation);
    }
    payload
}

pub(super) fn configuration_problem(status: u16, body: &Value) -> Option<ConfigurationProblem> {
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)model name|\.model\b|not found for api version|\bmodels?\b[^\n]{0,120}?\b(not found|not supported for generatecontent|does not exist|is not available|no longer available|deprecated|retired|discontinued)\b|thinking").unwrap()
    });
    static FIELD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(^|\.)model$|thinking").unwrap());
    if status != 400 {
        return None;
    }
    let error = &body["error"];
    let details = &error["details"];
    let message = field_text(&error["message"]);
    if error["status"] == "FAILED_PRECONDITION"
        || message.to_ascii_lowercase().contains("api key")
        || entries(details).any(|detail| {
            matches!(
                detail["reason"].as_str(),
                Some("API_KEY_INVALID" | "API_KEY_EXPIRED")
            )
        })
    {
        return Some(ConfigurationProblem::Key);
    }
    (MODEL.is_match(message)
        || entries(details)
            .flat_map(|detail| entries(&detail["fieldViolations"]))
            .any(|violation| FIELD.is_match(field_text(&violation["field"]))))
    .then_some(ConfigurationProblem::Model)
}

pub(super) fn parse(body: &Value, model: &str) -> Result<AiResult, AiError> {
    if !body["promptFeedback"]["blockReason"].is_null() {
        return Err(AiError::Blocked);
    }
    let candidate = &body["candidates"][0];
    let reason = candidate["finishReason"].as_str();
    let usage = &body["usageMetadata"];
    let stop = match reason {
        Some("MAX_TOKENS") => Stop::Length,
        Some("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII") => {
            Stop::Blocked
        }
        _ => Stop::End,
    };
    finish(AiResult {
        text: entries(&candidate["content"]["parts"])
            .filter(|part| part["thought"] != true)
            .map(|part| field_text(&part["text"]))
            .collect(),
        finish_reason: reason.map(str::to_owned),
        model: model.into(),
        truncated: stop == Stop::Length,
        thoughts_tokens: usage["thoughtsTokenCount"].as_u64(),
        output_tokens: usage["candidatesTokenCount"].as_u64(),
        input_tokens: usage["promptTokenCount"].as_u64(),
        stop,
    })
}
