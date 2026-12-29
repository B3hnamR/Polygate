//! Count known fields only. Never copy user-defined keys, prompt text, tool
//! definitions, arbitrary endpoint paths, unrestricted header values or URL credentials.
use axum::http::HeaderMap;
use serde_json::{Value, json};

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
        "x-session-id",
        "x-opencode-session",
    ]
    .into_iter()
    .filter(|name| h.contains_key(*name))
    .collect();
    let auth = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, key)| {
            if key == "public" {
                "Bearer public".into()
            } else {
                format!("Bearer key ({} chars)", key.len())
            }
        })
        .or_else(|| {
            h.get("x-api-key")
                .map(|v| format!("API key ({} chars)", v.len()))
        });
    let mut identity = json!({});
    for name in ["x-session-id", "x-opencode-session"] {
        if let Some(value) = h.get(name) {
            let hash = ring::digest::digest(&ring::digest::SHA256, value.as_bytes());
            let short = u32::from_be_bytes(hash.as_ref()[..4].try_into().unwrap());
            let prefix = if value.as_bytes().starts_with(b"ses_") {
                "ses_"
            } else {
                ""
            };
            identity[name] = json!(format!("{prefix}\u{2026}len{}#{short:08x}", value.len()));
        }
    }
    let mut values = json!({});
    if let Some(ua) = h.get("user-agent").and_then(|v| v.to_str().ok())
        && let Some(version) = ua.strip_prefix("kilo/latest/")
        && version.len() <= 24
        && version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        values["user-agent"] = json!(ua);
    }
    json!({"names":names,"auth":auth,"values":values,"identity":identity})
}

pub(super) fn body(v: &Value, bytes: usize) -> Value {
    let mut roles = std::collections::BTreeMap::new();
    let mut user_chars = 0usize;
    let mut tag = false;
    let mut blocks = 0;
    let mut with_dir = 0;
    let mut directory = false;
    let mut chars = 0;
    let mut system = |text: &str| {
        chars += text.encode_utf16().count();
        tag |= text.contains("<env>");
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
        if role == "user" {
            let text_len = |v: &Value| v.as_str().map_or(0, |t| t.encode_utf16().count());
            user_chars += text_len(&m["content"]);
            for part in m["content"].as_array().into_iter().flatten() {
                user_chars += text_len(&part["text"]);
            }
        }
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
    let effort = v["reasoning_effort"]
        .as_str()
        .filter(|s| matches!(*s, "none" | "minimal" | "low" | "medium" | "high" | "xhigh"));
    let choice = v["tool_choice"]
        .as_str()
        .filter(|s| matches!(*s, "auto" | "required" | "none" | "any"));
    let model = v["model"].as_str().filter(|id| {
        id.len() <= 200
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/:".contains(&b))
            && !id.contains("://")
            && super::native_diagnostics::redact(id) == *id
    });
    json!({"bytes":bytes,"userChars":user_chars,"model":model,"reasoningEffort":effort,"toolChoice":choice,"keys":keys,"stream":v["stream"].as_bool().unwrap_or(false),
        "maxTokens":max,"messages":messages.map_or(0,Vec::len),"roles":roles,"systemChars":chars,
        "tools":tools.map_or(0,Vec::len),"toolSchemaBytes":tools.map_or(0,|t|serde_json::to_vec(t).map_or(0,|b|b.len())),
        "env":{"tagPresent":tag,"blocks":blocks,"blocksWithWorkingDirectory":with_dir,"workingDirectoryAnywhereInSystem":directory}})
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

pub(super) fn response_headers(h: &HeaderMap) -> Value {
    let mut names = Vec::new();
    let mut values = json!({});
    for name in [
        "content-type",
        "retry-after",
        "cf-ray",
        "x-ratelimit-remaining",
        "set-cookie",
    ] {
        let Some(value) = h.get(name) else { continue };
        names.push(name);
        let Ok(value) = value.to_str() else { continue };
        if value.is_empty() || value.len() > 64 {
            continue;
        }
        let safe = match name {
            "retry-after" | "x-ratelimit-remaining" => value.bytes().all(|b| b.is_ascii_digit()),
            "cf-ray" => value.split_once('-').is_some_and(|(hex, region)| {
                !hex.is_empty()
                    && hex.len() <= 32
                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    && region.len() == 3
                    && region.bytes().all(|b| b.is_ascii_uppercase())
            }),
            "content-type" => matches!(
                value,
                "application/json" | "text/event-stream" | "text/plain"
            ),
            _ => false,
        };
        if safe {
            values[name] = json!(value);
        }
    }
    json!({"names":names,"values":values})
}

#[cfg(test)]
#[path = "shape_tests.rs"]
mod tests;
