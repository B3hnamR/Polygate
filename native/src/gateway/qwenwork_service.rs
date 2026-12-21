//! Standalone native Rust QwenWork pool orchestrator.
//! Reuses an isolated `PoolCoordinator` + `qwenwork_http::send` for balance polling,
//! device-token refresh, and multi-account failover without Bun.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use super::qwenwork_http;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct QwenWorkService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
}

impl QwenWorkService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::new(),
        }
    }

    pub async fn refresh_device_token(
        &self,
        account_id: &str,
        refresh_token: &str,
    ) -> Result<Value, String> {
        self.refresh_device_token_via_exit(&Exit::Direct {}, account_id, refresh_token)
            .await
    }

    pub(super) async fn refresh_device_token_via_exit(
        &self,
        exit: &Exit,
        account_id: &str,
        refresh_token: &str,
    ) -> Result<Value, String> {
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        let body = serde_json::to_string(&json!({ "refreshToken": refresh_token }))
            .map_err(|e| e.to_string())?;
        let transport: qwenwork_http::Transport = serde_json::from_value(json!({
            "operation": "deviceTokenRefresh",
            "headers": headers,
            "body": body
        }))
        .map_err(|e| e.to_string())?;
        let url = format!("{}/api/v1/deviceToken/refresh", self.base_url);
        let resp = qwenwork_http::send(&self.client, exit.clone(), url, transport)
            .await
            .map_err(|s| format!("HTTP {s}"))?;
        if !resp.status().is_success() {
            return Err(format!("Refresh HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        if let Some(tok) = doc
            .get("accessToken")
            .or_else(|| doc.get("data").and_then(|d| d.get("accessToken")))
            .and_then(Value::as_str)
        {
            self.pool
                .update_tokens(account_id, tok.to_owned(), None, None);
        }
        Ok(doc)
    }

    pub async fn fetch_balance(
        &self,
        account_id: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        self.fetch_balance_via_exit(&Exit::Direct {}, account_id, access_token)
            .await
    }

    pub(super) async fn fetch_balance_via_exit(
        &self,
        exit: &Exit,
        account_id: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("accept".into(), "application/json".into());
        headers.insert("authorization".into(), format!("Bearer {access_token}"));
        let transport: qwenwork_http::Transport = serde_json::from_value(json!({
            "operation": "userBalance",
            "headers": headers
        }))
        .map_err(|e| e.to_string())?;
        let url = format!("{}/api/v1/adapter/user/balance", self.base_url);
        let resp = qwenwork_http::send(&self.client, exit.clone(), url, transport)
            .await
            .map_err(|s| format!("HTTP {s}"))?;
        if !resp.status().is_success() {
            return Err(format!("Balance HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        if let Some(credits) = doc
            .get("credits")
            .or_else(|| doc.get("data").and_then(|d| d.get("credits")))
            .and_then(Value::as_f64)
        {
            self.pool.update_credits(account_id, credits);
        }
        Ok(doc)
    }

    pub async fn send_chat(
        &self,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        self.send_chat_via_exit(&Exit::Direct {}, affinity_key, upstream_model, body, now_ms)
            .await
    }

    pub(super) async fn send_chat_via_exit(
        &self,
        exit: &Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        let url = format!("{}/v1/chat/completions", self.base_url);
        let mut tried = Vec::new();
        for _ in 0..self.pool.config().max_attempts {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let mut token = lease.account.access_token.clone();
            if lease
                .account
                .needs_refresh(now_ms, self.pool.config().refresh_lead_ms)
                && let Some(ref rt) = lease.account.refresh_token
                && let Ok(refreshed) = self.refresh_device_token_via_exit(exit, &acct_id, rt).await
                && let Some(fresh) = refreshed
                    .get("accessToken")
                    .or_else(|| refreshed.get("data").and_then(|d| d.get("accessToken")))
                    .and_then(Value::as_str)
            {
                token = fresh.to_owned();
            }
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
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted =
                        status == 402 || text.to_ascii_lowercase().contains("quota_exceeded");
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
        Err("No eligible QwenWork accounts available".to_owned())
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
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn polls_balance_marks_zero_exceeded_and_uses_healthy_account() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/v1/adapter/user/balance",
                get(|headers: HeaderMap| async move {
                    let auth = headers["authorization"].to_str().unwrap_or("");
                    let credits = if auth == "Bearer empty" { 0.0 } else { 25.0 };
                    axum::Json(json!({ "credits": credits }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|headers: HeaderMap| async move {
                    if headers["authorization"] == "Bearer good" {
                        (StatusCode::OK, "qwen-ok")
                    } else {
                        (StatusCode::PAYMENT_REQUIRED, "quota_exceeded")
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = QwenWorkService::new(format!("http://{addr}"), PoolConfig::default());
        for (id, tok) in [("qw1", "empty"), ("qw2", "good")] {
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
        svc.fetch_balance("qw1", "empty").await.unwrap();
        svc.fetch_balance("qw2", "good").await.unwrap();
        assert_eq!(svc.pool.ready_count(1000), 1);

        let (st, text, acct) = svc
            .send_chat(None, "qwen3-coder", &json!({ "messages": [] }), 1000)
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(text, "qwen-ok");
        assert_eq!(acct, "qw2");
    }
}
