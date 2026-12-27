//! Transform only the generation payload and model policy. Account selection,
//! credentials and transport are kept out of this in-process conversion.
use super::provider_bridge::{transform, truthy};
use serde::Deserialize;
use serde_json::{Value, json};

#[path = "qwenwork/blocks.rs"]
mod blocks;
#[path = "deepai/mod.rs"]
pub(super) mod deepai;
#[path = "qwenwork/messages.rs"]
mod messages;
#[path = "zai/mod.rs"]
mod zai;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    kind: String,
    model: String,
    chat: Value,
    max_output: Option<f64>,
    #[serde(default)]
    messages: bool,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    toggle: bool,
    effort: Option<String>,
}

fn prepare(req: Request) -> Result<Value, &'static str> {
    let mut chat = req.chat;
    if !chat.is_object() {
        return Err("messages");
    }
    if req.kind == "zai" {
        return Ok(zai::generation(&req.model, &chat));
    }
    if req.kind == "zai-annotate" {
        return zai::annotations(chat);
    }
    if req.kind == "zai-blocks" {
        return Ok(zai::blocks(&chat));
    }
    if req.kind == "deepai-compact" {
        return deepai::fit(chat).ok_or("messages");
    }
    if req.kind == "deepai" {
        return Ok(deepai::responses(&req.model, &chat));
    }
    let buddy = req.kind == "workbuddy";
    if buddy {
        chat["model"] = json!(
            req.model
                .split_once(':')
                .map_or(req.model.as_str(), |(_, id)| id)
        );
        chat["stream"] = json!(true);
    } else if req.kind == "qwenwork" {
        if chat["reasoning_effort"].is_null()
            && chat["thinking"].is_null()
            && req.reasoning
            && let Some(effort) = req.effort.filter(|s| s != "auto")
        {
            chat["reasoning_effort"] = Value::String(effort);
        }
        if req.toggle && chat["thinking"].is_null() && truthy(&chat["reasoning_effort"]) {
            chat["thinking"] = if chat["reasoning_effort"] == "none" {
                json!({"type":"disabled"})
            } else {
                json!({"type":"enabled","clear_thinking":false})
            };
        }
        if req.messages {
            chat = messages::convert(&req.model, &chat)?;
        } else {
            chat["model"] = Value::String(req.model);
            chat["stream"] = json!(true);
            if !chat["stream_options"].is_object() {
                chat["stream_options"] = json!({});
            }
            chat["stream_options"]["include_usage"] = json!(true);
        }
    } else {
        return Err("provider");
    }
    if !chat["max_completion_tokens"].is_null() {
        let map = chat.as_object_mut().ok_or("messages")?;
        let limit = map.remove("max_completion_tokens").ok_or("messages")?;
        if buddy || chat["max_tokens"].is_null() {
            chat["max_tokens"] = limit;
        }
    }
    if let Some(max) = req.max_output.filter(|n| *n > 0.)
        && chat["max_tokens"].as_f64().is_some_and(|n| n > max)
    {
        chat["max_tokens"] = json!(max);
    }
    Ok(chat)
}

fn normalize(input: &[u8]) -> Option<Vec<u8>> {
    let request = serde_json::from_slice(input).ok()?;
    let result = match prepare(request) {
        Ok(payload) => json!({"payload":payload}),
        Err(error) => json!({"error":error}),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller retains separate readable input and writable output buffers during
/// this call. A negative result specifies the required output capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_provider_payload_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: caller provides the required disjoint live buffers.
    unsafe { transform(normalize, input, len, out, capacity) }
}

#[cfg(test)]
#[path = "payload_tests.rs"]
mod tests;
