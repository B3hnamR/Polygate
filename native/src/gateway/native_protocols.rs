//! Native Bun-free client API key verification and `/v1/messages/count_tokens`,
//! `/v1/messages`, and `/v1/responses` protocol endpoints.
#![allow(dead_code)]
use super::catalog;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

/// Constant-time check for client API key via `Authorization: Bearer` or `x-api-key`.
/// If no keys are configured in `settings.keys`, loopback requests are permitted.
pub fn client_key_allowed(settings: &Value, headers: &HeaderMap) -> bool {
    let Some(keys) = settings.get("keys").and_then(Value::as_array) else {
        return true;
    };
    let active: Vec<&str> = keys
        .iter()
        .filter(|k| k.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .filter_map(|k| k.get("value").and_then(Value::as_str))
        .filter(|v| !v.is_empty())
        .collect();
    if active.is_empty() {
        return true;
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
                .unwrap_or(raw)
        })
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()));
    let Some(candidate) = supplied else {
        return false;
    };
    active.iter().any(|expected| {
        candidate.len() == expected.len()
            && bool::from(candidate.as_bytes().ct_eq(expected.as_bytes()))
    })
}

pub async fn handle_count_tokens(body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": { "message": "Request body too large", "type": "invalid_request_error" } }),
        );
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Invalid JSON body", "type": "invalid_request_error" } }),
        );
    };
    super::direct::json_response(StatusCode::OK, catalog::estimate(&payload))
}

/// Returns the matched client API key's display name or id (never the raw secret).
pub fn matched_key_label(settings: &Value, headers: &HeaderMap) -> String {
    let Some(keys) = settings.get("keys").and_then(Value::as_array) else {
        return String::new();
    };
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
                .unwrap_or(raw)
        })
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()));
    let Some(candidate) = supplied else {
        return String::new();
    };
    for k in keys {
        if !k.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
            continue;
        }
        let Some(expected) = k
            .get("value")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        if candidate.len() == expected.len()
            && bool::from(candidate.as_bytes().ct_eq(expected.as_bytes()))
        {
            return k
                .get("name")
                .or_else(|| k.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("key")
                .to_owned();
        }
    }
    String::new()
}

/// Converts a minimal Anthropic `/v1/messages` or OpenAI `/v1/responses` payload
/// into Chat Completions shape, dispatches natively, and projects the reply back.
pub async fn handle_protocol_chat(
    state: &StandaloneState,
    kind: &str,
    key_label: &str,
    body: Body,
) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": { "message": "Request body too large", "type": "invalid_request_error" } }),
        );
    };
    let Ok(mut payload) = serde_json::from_slice::<Value>(&bytes) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Invalid JSON body", "type": "invalid_request_error" } }),
        );
    };
    if kind == "completions"
        && payload.get("messages").is_none()
        && let Some(prompt) = payload.get("prompt").cloned()
    {
        let text = match prompt {
            Value::String(s) => s,
            Value::Array(arr) => arr
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "messages".into(),
                json!([{ "role": "user", "content": text }]),
            );
        }
    }
    if kind == "responses"
        && payload.get("messages").is_none()
        && let Some(input) = payload.get("input").cloned()
    {
        let messages = match input {
            Value::String(s) => json!([{ "role": "user", "content": s }]),
            Value::Array(arr) => Value::Array(arr),
            _ => json!([]),
        };
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("messages".into(), messages);
        }
    }
    if let Some(obj) = payload.as_object_mut() {
        // Projection below parses a collected JSON chat completion.
        obj.insert("stream".into(), json!(false));
    }
    let normalized = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
    let resp = super::native_inference::handle_chat_completions_for(
        state,
        kind,
        key_label,
        Body::from(normalized),
    )
    .await;
    if !resp.status().is_success() {
        return resp;
    }
    let raw = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let parsed: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
    let text = parsed
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("polygate");
    let projected = if kind == "messages" {
        json!({
            "id": parsed.get("id").cloned().unwrap_or_else(|| json!("msg_native")),
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [{ "type": "text", "text": text }],
            "stop_reason": "end_turn",
        })
    } else if kind == "completions" {
        json!({
            "id": parsed.get("id").cloned().unwrap_or_else(|| json!("cmpl_native")),
            "object": "text_completion",
            "model": model,
            "choices": [{
                "text": text,
                "index": 0,
                "finish_reason": parsed
                    .get("choices")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("finish_reason"))
                    .cloned()
                    .unwrap_or_else(|| json!("stop")),
            }],
            "usage": parsed.get("usage").cloned().unwrap_or_else(|| json!({})),
        })
    } else {
        json!({
            "id": parsed.get("id").cloned().unwrap_or_else(|| json!("resp_native")),
            "object": "response",
            "status": "completed",
            "model": model,
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": text }],
            }],
        })
    };
    super::direct::json_response(StatusCode::OK, projected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_constant_time_bearer_and_x_api_key_checks() {
        let open = json!({ "keys": [] });
        assert!(client_key_allowed(&open, &HeaderMap::new()));

        let locked = json!({
            "keys": [
                { "id": "k1", "value": "pg-secret-1", "enabled": true },
                { "id": "k2", "value": "pg-disabled", "enabled": false }
            ]
        });
        assert!(!client_key_allowed(&locked, &HeaderMap::new()));

        let mut ok_bearer = HeaderMap::new();
        ok_bearer.insert(header::AUTHORIZATION, "Bearer pg-secret-1".parse().unwrap());
        assert!(client_key_allowed(&locked, &ok_bearer));

        let mut ok_x = HeaderMap::new();
        ok_x.insert("x-api-key", "pg-secret-1".parse().unwrap());
        assert!(client_key_allowed(&locked, &ok_x));

        let mut disabled = HeaderMap::new();
        disabled.insert("x-api-key", "pg-disabled".parse().unwrap());
        assert!(!client_key_allowed(&locked, &disabled));
    }

    #[tokio::test]
    async fn counts_tokens_natively() {
        let resp = handle_count_tokens(Body::from(
            r#"{"messages":[{"role":"user","content":"hello world"}]}"#,
        ))
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1024).await.unwrap())
                .unwrap();
        assert_eq!(data["estimated"], true);
        assert!(data["input_tokens"].as_u64().unwrap() > 0);
    }
}
