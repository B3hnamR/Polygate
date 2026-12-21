//! Standalone native Rust DeepAI pool orchestrator with isolated `PoolCoordinator`,
//! optional proof-token header forwarding, and multi-account failover without Bun.
#![allow(dead_code)]
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::Value;

pub struct DeepAiService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
}

impl DeepAiService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::new(),
        }
    }

    pub async fn send_chat(
        &self,
        affinity_key: Option<&str>,
        upstream_model: &str,
        proof_token: Option<&str>,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        self.send_chat_via_exit(
            &super::compatible_exit::Exit::Direct {},
            affinity_key,
            upstream_model,
            proof_token,
            body,
            now_ms,
        )
        .await
    }

    pub(super) async fn send_chat_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        proof_token: Option<&str>,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        let url = format!("{}/chat_response", self.base_url);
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
            }
            let mut req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &url,
            )?
            .header("api-key", &token)
            .json(&payload);
            if let Some(proof) = proof_token.filter(|p| !p.is_empty()) {
                req = req.header("x-deepai-proof", proof);
            }
            match req.send().await {
                Ok(r) => {
                    let status = r.status().as_u16();
                    let text = r.text().await.unwrap_or_default();
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted = status == 402 || text.to_ascii_lowercase().contains("quota");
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
        Err("No eligible DeepAI accounts available".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pool_coordinator::PoolAccount;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        routing::post,
    };
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn forwards_proof_header_and_rotates_on_429() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/chat_response",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["x-deepai-proof"], "proof-xyz");
                if headers["api-key"] == "k1" {
                    (StatusCode::TOO_MANY_REQUESTS, "slow down")
                } else {
                    (StatusCode::OK, "deepai-ok")
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = DeepAiService::new(format!("http://{addr}"), PoolConfig::default());
        for (id, tok) in [("d1", "k1"), ("d2", "k2")] {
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
        let (st, text, acct) = svc
            .send_chat(
                None,
                "standard",
                Some("proof-xyz"),
                &json!({ "messages": [] }),
                1000,
            )
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(text, "deepai-ok");
        assert_eq!(acct, "d2");
    }
}
