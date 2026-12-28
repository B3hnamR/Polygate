//! Count known fields only. Never copy user-defined keys, prompt text, tool
//! definitions, arbitrary endpoint paths, header values or URL credentials.
use axum::http::HeaderMap;
use serde_json::{json, Value};

pub(super) fn headers(h: &HeaderMap) -> Value {
    let names: Vec<_> = [
        "accept",
        "authorization",
        "content-type",
        "content-length",
        "user-agent",
        "x-api-key",
        "anthropic-version",
        "retry-after",
    ]
    .into_iter()
    .filter(|name| h.contains_key(*name))
    .collect();
    let auth = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, key)| format!("Bearer key ({} chars)", key.len()))
        .or_else(|| {
            h.get("x-api-key")
                .map(|v| format!("API key ({} chars)", v.len()))
        });
    json!({"names":names,"auth":auth})
}

pub(super) fn body(v: &Value, bytes: usize) -> Value {
    let mut roles = std::collections::BTreeMap::new();
    let mut blocks = 0;
    let mut with_dir = 0;
    let mut directory = false;
    let mut chars = 0;
    let mut system = |text: &str| {
        chars += text.encode_utf16().count();
        directory |= text.contains("Working directory:");
        for part in text.split("<env>").skip(1) {
            if let Some((inner, _)) = part.split_once("</env>") {
                blocks += 1;
                with_dir += usize::from(inner.contains("Working directory:"));
            }
        }
    };
    if let Some(prompt) = v["system"].as_str() {
        system(prompt);
    }
    let messages = v["messages"].as_array().or_else(|| v["input"].as_array());
    for m in messages.into_iter().flatten() {
        let role = m["role"]
            .as_str()
            .filter(|r| {
                matches!(
                    *r,
                    "system" | "assistant" | "user" | "tool" | "developer" | "function"
                )
            })
            .unwrap_or("other");
        *roles.entry(role).or_insert(0usize) += 1;
        if matches!(role, "system" | "developer") {
            if let Some(s) = m["content"].as_str() {
                system(s);
            }
            for part in m["content"].as_array().into_iter().flatten() {
                if let Some(s) = part["text"].as_str() {
                    system(s);
                }
            }
        }
    }
    let tools = v["tools"].as_array();
    let max = ["max_tokens", "max_completion_tokens", "max_output_tokens"]
        .iter()
        .find_map(|k| v[*k].as_u64());
    let keys: Vec<_> = [
        "model",
        "stream",
        "stream_options",
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "system",
        "messages",
        "input",
        "tools",
        "tool_choice",
        "reasoning_effort",
        "temperature",
        "top_p",
        "n",
    ]
    .into_iter()
    .filter(|k| v.get(*k).is_some())
    .collect();
    json!({"bytes":bytes,"keys":keys,"stream":v["stream"].as_bool().unwrap_or(false),
        "maxTokens":max,"messages":messages.map_or(0,Vec::len),"roles":roles,"systemChars":chars,
        "tools":tools.map_or(0,Vec::len),"toolSchemaBytes":tools.map_or(0,|t|serde_json::to_vec(t).map_or(0,|b|b.len())),
        "env":{"blocks":blocks,"blocksWithWorkingDirectory":with_dir,"workingDirectoryAnywhereInSystem":directory}})
}

pub(super) fn outbound(request: &reqwest::Request, payload: &Value) -> Value {
    let bytes = request
        .body()
        .and_then(|b| b.as_bytes())
        .map_or(0, <[u8]>::len);
    let path = if request.url().path().ends_with("/v1/chat/completions") {
        "/v1/chat/completions"
    } else {
        "/chat/completions"
    };
    json!({"method":"POST","url":path,"headers":headers(request.headers()),"body":body(payload,bytes)})
}
