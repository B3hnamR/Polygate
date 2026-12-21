//! Standalone native Rust Z.ai pool orchestrator with isolated `PoolCoordinator`,
//! edge circuit-breaker tracking, and multi-account failover without Bun.
#![allow(dead_code)]
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::Value;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub struct ZaiService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
    edge_failures: AtomicU32,
    edge_open_until_ms: AtomicU64,
}

impl ZaiService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::new(),
            edge_failures: AtomicU32::new(0),
            edge_open_until_ms: AtomicU64::new(0),
        }
    }

    pub fn edge_is_open(&self, now_ms: u64) -> bool {
        self.edge_open_until_ms.load(Ordering::Relaxed) > now_ms
    }

    pub fn reset_edge_breaker(&self) {
        self.edge_failures.store(0, Ordering::Relaxed);
        self.edge_open_until_ms.store(0, Ordering::Relaxed);
    }

    fn record_edge_result(&self, status: u16, now_ms: u64) {
        if status <= 400 || status == 404 {
            self.edge_failures.store(0, Ordering::Relaxed);
            self.edge_open_until_ms.store(0, Ordering::Relaxed);
        } else if status == 403 || status == 503 || status == 520 || status == 522 {
            let n = self.edge_failures.fetch_add(1, Ordering::Relaxed) + 1;
            if n >= 3 {
                self.edge_open_until_ms
                    .store(now_ms.saturating_add(60_000), Ordering::Relaxed);
            }
        }
    }

    pub async fn send_chat(
        &self,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        self.send_chat_via_exit(
            &super::compatible_exit::Exit::Direct {},
            affinity_key,
            upstream_model,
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
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        if self.edge_is_open(now_ms) {
            return Err("Z.ai edge circuit breaker is open".to_owned());
        }
        let url = format!("{}/api/chat/completions", self.base_url);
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
                    self.record_edge_result(status, now_ms);
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted =
                        status == 402 || text.to_ascii_lowercase().contains("insufficient balance");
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
        Err("No eligible Z.ai accounts available".to_owned())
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
    async fn rotates_past_exhausted_account_and_trips_edge_breaker_on_repeated_403() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/api/chat/completions",
            post(|headers: HeaderMap| async move {
                match headers["authorization"].to_str().unwrap_or("") {
                    "Bearer dry" => (StatusCode::PAYMENT_REQUIRED, "insufficient balance"),
                    "Bearer ok" => (StatusCode::OK, "zai-ok"),
                    _ => (StatusCode::FORBIDDEN, "cf block"),
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = ZaiService::new(format!("http://{addr}"), PoolConfig::default());
        for (id, tok) in [("z1", "dry"), ("z2", "ok")] {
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
            .send_chat(None, "glm-4.5", &json!({ "messages": [] }), 1000)
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(text, "zai-ok");
        assert_eq!(acct, "z2");

        for _ in 0..3 {
            svc.record_edge_result(403, 2000);
        }
        assert!(svc.edge_is_open(2000));
        assert!(!svc.edge_is_open(70_000));
    }
}
