//! Native Rust OpenCode Free catalog discovery & strict v2.0 model extraction.
//! Fetches through `opencode_http` (BoringSSL matching Bun 1.4.4's ClientHello) and persists
//! atomic catalog facts via `IdentityState::save_atomic`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::opencode_http;
use super::opencode_identity::{IdentityState, ModelFacts, parse_catalog_models};
use axum::http::StatusCode;
use serde_json::Value;
use std::collections::BTreeMap;

pub const CATALOG_URL: &str = "https://models.opencode.ai/experimental/v2.0/api.json?type=chat,decision,image,video,realtime,embedding,transcription,speech&include=openai-codex,openai-chatgpt";
pub const CATALOG_FALLBACK_URL: &str = "https://models.opencode.ai/api.json";

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogSnapshot {
    pub models: BTreeMap<String, ModelFacts>,
    pub active_free_ids: Vec<String>,
    pub authoritative: bool,
    pub chat_url: Option<String>,
    pub responses_url: Option<String>,
    pub models_url: Option<String>,
}

/// Strictly extracts active free chat models and optional `opencode.api` endpoint URLs.
/// Returns `None` if the JSON document lacks a valid `opencode.models` object.
pub fn extract_catalog_snapshot(doc: &Value) -> Option<CatalogSnapshot> {
    let oc = doc.get("opencode")?.as_object()?;
    let raw_models = oc.get("models")?.as_object()?;
    let models = parse_catalog_models(doc);
    let mut active_free_ids = Vec::new();
    for (id, entry) in raw_models {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let is_chat = match obj.get("type").and_then(Value::as_str) {
            Some(kind) => kind.eq_ignore_ascii_case("chat"),
            None => true,
        };
        if !is_chat {
            continue;
        }
        let lower = id.to_ascii_lowercase();
        if let Some(facts) = models.get(&lower)
            && facts.free
            && !facts.deprecated
        {
            active_free_ids.push(id.clone());
        }
    }
    active_free_ids.sort();
    let api_base = oc
        .get("api")
        .and_then(Value::as_str)
        .map(|s| s.trim_end_matches('/'));
    let (chat_url, responses_url, models_url) = match api_base {
        Some(base) if base.starts_with("https://opencode.ai/") => (
            Some(format!("{base}/chat/completions")),
            Some(format!("{base}/responses")),
            Some(format!("{base}/models")),
        ),
        _ => (None, None, None),
    };
    Some(CatalogSnapshot {
        models,
        active_free_ids,
        authoritative: true,
        chat_url,
        responses_url,
        models_url,
    })
}

/// Fetches and strictly parses the OpenCode Free catalog using BoringSSL TLS.
pub async fn fetch_catalog(
    url: &str,
    exit: Exit,
    user_agent: &str,
) -> Result<CatalogSnapshot, StatusCode> {
    let transport: opencode_http::Transport = serde_json::from_value(serde_json::json!({
        "method": "GET",
        "headers": {
            "accept": "application/json",
            "user-agent": user_agent,
        }
    }))
    .map_err(|_| StatusCode::BAD_REQUEST)?;
    let resp = opencode_http::send(exit, url.to_owned(), transport).await?;
    if !resp.status().is_success() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let doc: Value = serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?;
    extract_catalog_snapshot(&doc).ok_or(StatusCode::BAD_GATEWAY)
}

/// Applies a fresh authoritative snapshot onto an `IdentityState`.
pub fn apply_snapshot(state: &mut IdentityState, snap: CatalogSnapshot) {
    state.models = snap.models;
    if let Some(u) = snap.chat_url {
        state.chat_url = Some(u);
    }
    if let Some(u) = snap.responses_url {
        state.responses_url = Some(u);
    }
    if let Some(u) = snap.models_url {
        state.models_url = Some(u);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use serde_json::json;
    use tokio::net::TcpListener;

    #[test]
    fn extracts_free_chat_models_and_handles_all_paid_authoritative_catalog() {
        let doc = json!({
            "opencode": {
                "api": "https://opencode.ai/inference/openai/v1/",
                "models": {
                    "glm-5.3-flash": { "type": "chat", "cost": { "input": 0 }, "reasoning": true },
                    "deprecated-free": { "type": "chat", "cost": { "input": 0 }, "status": "deprecated" },
                    "embed-1": { "type": "embedding", "cost": { "input": 0 } },
                    "paid-pro": { "type": "chat", "cost": { "input": 3.0 } }
                }
            }
        });
        let snap = extract_catalog_snapshot(&doc).unwrap();
        assert_eq!(snap.active_free_ids, vec!["glm-5.3-flash"]);
        assert_eq!(
            snap.chat_url.as_deref(),
            Some("https://opencode.ai/inference/openai/v1/chat/completions")
        );
        assert!(snap.authoritative);

        let all_paid = json!({
            "opencode": { "models": { "paid": { "cost": { "input": 1.0 } } } }
        });
        let empty = extract_catalog_snapshot(&all_paid).unwrap();
        assert!(empty.active_free_ids.is_empty());
        assert!(empty.authoritative);

        assert!(extract_catalog_snapshot(&json!({ "wrong": {} })).is_none());
    }

    #[tokio::test]
    async fn fetches_and_applies_catalog_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/api.json",
            get(|| async {
                axum::Json(json!({
                    "opencode": {
                        "api": "https://opencode.ai/inference/openai/v1",
                        "models": {
                            "deepseek-v4.1-flash": { "free": true, "reasoning": true }
                        }
                    }
                }))
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let snap = fetch_catalog(
            &format!("http://{addr}/api.json"),
            Exit::Direct {},
            "opencode/latest/2.6.3/cli",
        )
        .await
        .unwrap();
        assert_eq!(snap.active_free_ids, vec!["deepseek-v4.1-flash"]);
        let mut state = IdentityState::default();
        apply_snapshot(&mut state, snap);
        assert!(state.model_facts("deepseek-v4.1-flash").unwrap().free);
    }
}
