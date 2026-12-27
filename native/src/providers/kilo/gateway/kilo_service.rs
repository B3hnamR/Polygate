//! Standalone native Rust Kilo Gateway service (free catalog discovery, chat streaming,
//! 401 paid-model -> 404 normalization, 400 output-token clamp retry, and 429 address limit).
//! Uses `compatible::send_direct` / `reqwest` without Bun.
#![allow(dead_code)]
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

pub const KILO_BASE: &str = "https://api.kilo.ai/api/gateway";
pub const KILO_LIMIT_PAUSE_MS: u64 = 30 * 60_000;
pub const KILO_MODEL_PAUSE_MS: u64 = 2 * 60_000;
pub const KILO_CLAMPED_TOKENS: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KiloModel {
    pub id: String,
    pub name: String,
    pub context_length: u64,
    pub max_output: u64,
    pub reasoning: bool,
    pub tool_call: bool,
}

fn is_not_chat(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains("content-safety") || lower.contains("guard") || lower.contains("moderation")
}

pub fn is_address_limit(status: u16, message: &str) -> bool {
    status == 429 && message.contains("PROMOTION_MODEL_LIMIT_REACHED")
}

pub fn normalize_status(status: u16, body: &str) -> u16 {
    if status == 401
        && body
            .to_ascii_lowercase()
            .contains("paid_model_auth_required")
    {
        404
    } else {
        status
    }
}

pub fn clamp_keys(body: &Value) -> Vec<&'static str> {
    let mut keys = Vec::new();
    for key in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
        if let Some(n) = body.get(key).and_then(Value::as_f64)
            && n.is_finite()
            && n > KILO_CLAMPED_TOKENS as f64
        {
            keys.push(key);
        }
    }
    keys
}

pub fn parse_free_catalog(doc: &Value) -> Result<Vec<KiloModel>, &'static str> {
    let list = doc
        .get("data")
        .or_else(|| doc.get("models"))
        .and_then(Value::as_array)
        .ok_or("no_model_list")?;
    let mut out = Vec::new();
    for entry in list {
        let Some(obj) = entry.as_object() else {
            return Err("invalid_entry");
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            return Err("invalid_entry");
        };
        if id.trim().is_empty() {
            return Err("invalid_entry");
        }
        let Some(is_free) = obj.get("isFree").and_then(Value::as_bool) else {
            return Err("invalid_entry");
        };
        if !is_free || is_not_chat(id) {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        let context_length = obj
            .get("context_length")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or(0, |v| v as u64);
        let max_output = obj
            .get("top_provider")
            .and_then(|tp| tp.get("max_completion_tokens"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or(0, |v| v as u64);
        let params: Vec<&str> = obj
            .get("supported_parameters")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let reasoning = params.contains(&"reasoning");
        let tool_call = params.is_empty() || params.contains(&"tools");
        out.push(KiloModel {
            id: id.to_owned(),
            name,
            context_length,
            max_output,
            reasoning,
            tool_call,
        });
    }
    Ok(out)
}

pub async fn fetch_catalog(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<KiloModel>, String> {
    fetch_catalog_via_exit(
        client,
        &super::compatible_exit::Exit::Direct {},
        base_url,
        api_key,
    )
    .await
}

pub(super) async fn fetch_catalog_via_exit(
    client: &reqwest::Client,
    exit: &super::compatible_exit::Exit,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<KiloModel>, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req =
        super::native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?
            .timeout(Duration::from_secs(30));
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Catalog HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
    parse_free_catalog(&doc).map_err(|e| format!("Catalog error: {e}"))
}

pub async fn send_chat(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    upstream_model: &str,
    body: &Value,
) -> Result<(u16, String, bool), String> {
    send_chat_via_exit(
        client,
        &super::compatible_exit::Exit::Direct {},
        base_url,
        api_key,
        upstream_model,
        body,
    )
    .await
}

pub(super) async fn send_chat_via_exit(
    client: &reqwest::Client,
    exit: &super::compatible_exit::Exit,
    base_url: &str,
    api_key: Option<&str>,
    upstream_model: &str,
    body: &Value,
) -> Result<(u16, String, bool), String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let wants_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let send_once = |payload: Value| {
        let req_res = super::native_exit_resolver::request_for_exit(
            client,
            exit,
            reqwest::Method::POST,
            &url,
        );
        async move {
            let mut req = req_res?.timeout(Duration::from_secs(120)).json(&payload);
            if wants_stream {
                req = req.header("accept", "text/event-stream");
            }
            // Never send placeholder Authorization header on Kilo anonymous free tier.
            if let Some(key) = api_key.filter(|k| !k.is_empty()) {
                req = req.bearer_auth(key);
            }
            req.send().await.map_err(|e| e.to_string())
        }
    };

    let mut payload = body.clone();
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("model".into(), Value::String(upstream_model.to_owned()));
        obj.insert("stream".into(), Value::Bool(wants_stream));
    }

    let first = send_once(payload.clone()).await?;
    let mut status = first.status().as_u16();
    let mut text = first.text().await.map_err(|e| e.to_string())?;
    let mut clamped = false;

    if status == 400 {
        let keys = clamp_keys(&payload);
        if !keys.is_empty() {
            if let Some(obj) = payload.as_object_mut() {
                for key in keys {
                    obj.insert(key.into(), json!(KILO_CLAMPED_TOKENS));
                }
            }
            if let Ok(retry) = send_once(payload).await {
                let r_status = retry.status().as_u16();
                if r_status < 400 {
                    status = r_status;
                    text = retry.text().await.unwrap_or_default();
                    clamped = true;
                }
            }
        }
    }

    let final_status = normalize_status(status, &text);
    let _ = StatusCode::from_u16(final_status);
    Ok((final_status, text, clamped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::HeaderMap,
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn fetches_free_catalog_clamps_tokens_and_maps_paid_401_to_404() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let att_c = attempts.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/models",
                get(|headers: HeaderMap| async move {
                    assert!(headers.get("authorization").is_none());
                    axum::Json(json!({
                        "data": [
                            { "id": "free-chat", "isFree": true, "context_length": 16384, "supported_parameters": ["reasoning", "tools"] },
                            { "id": "free-guard", "isFree": true, "context_length": 4096 },
                            { "id": "paid-chat", "isFree": false, "context_length": 8192 }
                        ]
                    }))
                }),
            )
            .route(
                "/chat/completions",
                post(move |axum::Json(body): axum::Json<Value>| {
                    let attempts = att_c.clone();
                    async move {
                        let n = attempts.fetch_add(1, Ordering::SeqCst);
                        if body["model"] == "paid-chat" {
                            return (StatusCode::UNAUTHORIZED, "PAID_MODEL_AUTH_REQUIRED");
                        }
                        if n == 0 {
                            assert_eq!(body["max_tokens"], 8192);
                            (StatusCode::BAD_REQUEST, "too many tokens")
                        } else {
                            assert_eq!(body["max_tokens"], KILO_CLAMPED_TOKENS);
                            (StatusCode::OK, "data: [DONE]\n\n")
                        }
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let client = reqwest::Client::new();
        let models = fetch_catalog(&client, &base, None).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "free-chat");
        assert!(models[0].reasoning && models[0].tool_call);

        let (st, text, clamped) = send_chat(
            &client,
            &base,
            None,
            "free-chat",
            &json!({ "max_tokens": 8192, "messages": [], "stream": true }),
        )
        .await
        .unwrap();
        assert_eq!(st, 200);
        assert!(clamped);
        assert!(text.contains("[DONE]"));

        let (paid_st, _, _) = send_chat(&client, &base, None, "paid-chat", &json!({}))
            .await
            .unwrap();
        assert_eq!(paid_st, 404);
        assert!(is_address_limit(429, "PROMOTION_MODEL_LIMIT_REACHED"));
        assert!(!is_address_limit(429, "other"));
    }
}
