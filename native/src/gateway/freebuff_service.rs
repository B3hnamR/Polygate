//! Standalone native Rust Freebuff pool orchestrator with isolated `PoolCoordinator`,
//! catalog caching, wallet balance updates, and bearer chat failover without Bun.
#![allow(dead_code)]
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::Value;
use std::sync::RwLock;

pub struct FreebuffService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
    cached_models: RwLock<Vec<String>>,
}

impl FreebuffService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::new(),
            cached_models: RwLock::new(Vec::new()),
        }
    }

    pub fn cached_models(&self) -> Vec<String> {
        self.cached_models
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub async fn refresh_catalog(&self, access_token: &str) -> Result<Vec<String>, String> {
        self.refresh_catalog_via_exit(&super::compatible_exit::Exit::Direct {}, access_token)
            .await
    }

    pub(super) async fn refresh_catalog_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        access_token: &str,
    ) -> Result<Vec<String>, String> {
        let url = format!("{}/api/v1/freebuff/models", self.base_url);
        let req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::GET,
            &url,
        )?;
        let resp = req
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Catalog HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        let ids: Vec<String> = doc
            .get("data")
            .or_else(|| doc.get("models"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(mut g) = self.cached_models.write() {
            *g = ids.clone();
        }
        Ok(ids)
    }

    pub async fn send_bearer_chat(
        &self,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        self.send_bearer_chat_via_exit(
            &super::compatible_exit::Exit::Direct {},
            affinity_key,
            upstream_model,
            body,
            now_ms,
        )
        .await
    }

    pub(super) async fn send_bearer_chat_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        let url = format!("{}/api/v1/chat/completions", self.base_url);
        let mut tried = Vec::new();
        for _ in 0..self.pool.config().max_attempts {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let token = lease.account.access_token.clone();
            let mut payload = body.clone();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("model".into(), Value::String(upstream_model.to_owned()));
                obj.insert("stream".into(), Value::Bool(true));
            }
            let req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &url,
            )?;
            match req.bearer_auth(&token).json(&payload).send().await {
                Ok(r) => {
                    let status = r.status().as_u16();
                    let text = r.text().await.unwrap_or_default();
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted = status == 402
                        || text.to_ascii_lowercase().contains("insufficient_freebucks");
                    lease.finish_fail(status, exhausted, 0, now_ms);
                    tried.push(acct_id);
                    if !matches!(status, 401 | 402 | 403 | 429 | 500..=599) {
                        return Ok((status, text, tried.pop().unwrap_or_default()));
                    }
                }
                Err(_) => {
                    lease.finish_fail(502, false, 0, now_ms);
                    tried.push(acct_id);
                }
            }
        }
        Err("No eligible Freebuff accounts available".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pool_coordinator::PoolAccount;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn caches_catalog_and_fails_over_on_insufficient_freebucks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/v1/freebuff/models",
                get(|| async { axum::Json(json!({ "data": [{ "id": "fb-fast" }] })) }),
            )
            .route(
                "/api/v1/chat/completions",
                post(|headers: HeaderMap| async move {
                    if headers["authorization"] == "Bearer empty" {
                        (StatusCode::PAYMENT_REQUIRED, "insufficient_freebucks")
                    } else {
                        (StatusCode::OK, "freebuff-ok")
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = FreebuffService::new(format!("http://{addr}"), PoolConfig::default());
        for (id, tok) in [("f1", "empty"), ("f2", "loaded")] {
            svc.pool.upsert(PoolAccount {
                id: id.into(),
                access_token: tok.into(),
                refresh_token: None,
                expires_at_ms: None,
                credits: None,
                paused: false,
                disabled: false,
                exceeded: false,
                cooldown_until_ms: 0,
                last_used_ms: 0,
                in_flight: 0,
                fail_count: 0,
            });
        }
        let models = svc.refresh_catalog("loaded").await.unwrap();
        assert_eq!(models, vec!["fb-fast"]);
        assert_eq!(svc.cached_models(), vec!["fb-fast"]);

        let (st, text, acct) = svc
            .send_bearer_chat(None, "fb-fast", &json!({ "messages": [] }), 1000)
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(text, "freebuff-ok");
        assert_eq!(acct, "f2");
    }
}
