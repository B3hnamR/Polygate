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
                req = req.header("x-deepai-code-proof", proof);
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
    pub(super) async fn detect_lane_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        api_key: &str,
        current_lane: &str,
    ) -> Result<String, String> {
        let url = format!("{}/models", self.base_url);
        let mut last_err = "All candidate lanes were rejected (426)".to_owned();
        for candidate in lane_candidates(current_lane) {
            let req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::GET,
                &url,
            )?
            .header("api-key", api_key)
            .header("x-deepai-code-theos", &candidate)
            .timeout(std::time::Duration::from_secs(10));
            match req.send().await {
                Ok(r) if r.status().is_success() => return Ok(candidate),
                Ok(r) => {
                    last_err = format!("Lane {candidate} rejected (HTTP {})", r.status().as_u16())
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(last_err)
    }

    pub(super) async fn fetch_usage_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        api_key: &str,
        lane: &str,
    ) -> Result<Value, String> {
        let url = format!("{}/get_usage_summary", self.base_url);
        let req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::GET,
            &url,
        )?
        .header("api-key", api_key)
        .header(
            "x-deepai-code-theos",
            if lane.is_empty() { "9" } else { lane },
        )
        .timeout(std::time::Duration::from_secs(20));
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if status >= 400 {
            return Err(format!("DeepAI usage query failed (HTTP {status})"));
        }
        serde_json::from_str::<Value>(&text)
            .map_err(|_| "DeepAI usage summary response was not valid JSON".to_owned())
    }
}

pub fn lane_candidates(current_lane: &str) -> Vec<String> {
    let base: i32 = current_lane.trim().parse().unwrap_or(9);
    if base <= 0 {
        return vec!["9".to_owned()];
    }
    let mut out = Vec::new();
    for lane in base..=base + 6 {
        out.push(lane.to_string());
    }
    for lane in (2..base).rev() {
        out.push(lane.to_string());
    }
    out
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
    async fn forwards_proof_header_and_rotates_on_429() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/chat_response",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["x-deepai-code-proof"], "proof-xyz");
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

    #[tokio::test]
    async fn detects_lane_and_fetches_usage_via_exit() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/models",
                get(|headers: HeaderMap| async move {
                    if headers
                        .get("x-deepai-code-theos")
                        .and_then(|v| v.to_str().ok())
                        == Some("11")
                    {
                        (StatusCode::OK, "{}")
                    } else {
                        (StatusCode::UPGRADE_REQUIRED, "upgrade")
                    }
                }),
            )
            .route(
                "/get_usage_summary",
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["api-key"], "k-usage");
                    (StatusCode::OK, r#"{"used":42}"#)
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = DeepAiService::new(format!("http://{addr}"), PoolConfig::default());
        let exit = crate::gateway::compatible_exit::Exit::Direct {};
        let lane = svc
            .detect_lane_via_exit(&exit, "k-usage", "9")
            .await
            .unwrap();
        assert_eq!(lane, "11");
        let usage = svc
            .fetch_usage_via_exit(&exit, "k-usage", &lane)
            .await
            .unwrap();
        assert_eq!(usage["used"], 42);
    }
}
