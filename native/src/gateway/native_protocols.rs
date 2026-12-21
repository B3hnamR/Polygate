//! Native Bun-free client API key verification and `/v1/messages/count_tokens`.
#![allow(dead_code)]
use super::catalog;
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
