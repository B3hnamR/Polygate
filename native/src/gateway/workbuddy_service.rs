//! Standalone native Rust WorkBuddy pool orchestrator.
//! Reuses an isolated `PoolCoordinator` + `workbuddy_http::send` for token refresh,
//! billing summary reads, and multi-account failover without Bun.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use super::workbuddy_http;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct WorkBuddyService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    pub domain: String,
    client: reqwest::Client,
}

impl WorkBuddyService {
    pub fn new(base_url: impl Into<String>, domain: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            domain: domain.into(),
            client: reqwest::Client::new(),
        }
    }

    pub async fn refresh_account_token(
        &self,
        account_id: &str,
        refresh_token: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        self.refresh_account_token_via_exit(
            &Exit::Direct {},
            account_id,
            refresh_token,
            access_token,
        )
        .await
    }

    pub(super) async fn refresh_account_token_via_exit(
        &self,
        exit: &Exit,
        account_id: &str,
        refresh_token: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        headers.insert("x-domain".into(), self.domain.clone());
        headers.insert("authorization".into(), format!("Bearer {access_token}"));
        headers.insert("x-refresh-token".into(), refresh_token.to_owned());
        let transport: workbuddy_http::Transport = serde_json::from_value(json!({
            "operation": "tokenRefresh",
            "headers": headers,
            "body": "{}"
        }))
        .map_err(|e| e.to_string())?;
        let url = format!("{}/v2/plugin/auth/token/refresh", self.base_url);
        let resp = workbuddy_http::send(&self.client, exit.clone(), url, transport)
            .await
            .map_err(|s| format!("HTTP {s}"))?;
        if !resp.status().is_success() {
            return Err(format!("Refresh HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        if let Some(new_access) = doc
            .get("accessToken")
            .or_else(|| doc.get("data").and_then(|d| d.get("accessToken")))
            .and_then(Value::as_str)
        {
            let new_refresh = doc
                .get("refreshToken")
                .or_else(|| doc.get("data").and_then(|d| d.get("refreshToken")))
                .and_then(Value::as_str)
                .map(str::to_owned);
            self.pool
                .update_tokens(account_id, new_access.to_owned(), new_refresh, None);
        }
        Ok(doc)
    }

    pub async fn fetch_resource_summary(
        &self,
        account_id: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        self.fetch_resource_summary_via_exit(&Exit::Direct {}, account_id, access_token)
            .await
    }

    pub(super) async fn fetch_resource_summary_via_exit(
        &self,
        exit: &Exit,
        account_id: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        headers.insert("x-domain".into(), self.domain.clone());
        headers.insert("authorization".into(), format!("Bearer {access_token}"));
        let transport: workbuddy_http::Transport = serde_json::from_value(json!({
            "operation": "resourceSummary",
            "headers": headers,
            "body": "{}"
        }))
        .map_err(|e| e.to_string())?;
        let url = format!("{}/billing/meter/get-user-resource-summary", self.base_url);
        let resp = workbuddy_http::send(&self.client, exit.clone(), url, transport)
            .await
            .map_err(|s| format!("HTTP {s}"))?;
        if !resp.status().is_success() {
            return Err(format!("Summary HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        if let Some(rem) = doc
            .get("remaining")
            .or_else(|| doc.get("data").and_then(|d| d.get("remaining")))
            .and_then(Value::as_f64)
        {
            self.pool.update_credits(account_id, rem);
        }
        Ok(doc)
    }

    /// Dispatches a chat completion across WorkBuddy pool accounts, rotating on 429/401/5xx.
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
        let url = format!("{}/v2/chat/completions", self.base_url);
        let mut tried = Vec::new();
        let max_attempts = self.pool.config().max_attempts;

        for _ in 0..max_attempts {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let mut token = lease.account.access_token.clone();
            if lease
                .account
                .needs_refresh(now_ms, self.pool.config().refresh_lead_ms)
                && let Some(ref rt) = lease.account.refresh_token
                && let Ok(refreshed) = self
                    .refresh_account_token_via_exit(exit, &acct_id, rt, &token)
                    .await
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
            let resp = req.bearer_auth(&token).json(&payload).send().await;
            match resp {
                Ok(r) => {
                    let status = r.status().as_u16();
                    let text = r.text().await.unwrap_or_default();
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted =
                        status == 402 || text.to_ascii_lowercase().contains("insufficient_credit");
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
        Err("No eligible WorkBuddy accounts available".to_owned())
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
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn refreshes_expiring_token_and_rotates_on_429() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/v2/plugin/auth/token/refresh",
                post(|headers: HeaderMap| async move {
                    assert_eq!(headers["x-refresh-token"], "rt-1");
                    axum::Json(json!({ "accessToken": "fresh-1" }))
                }),
            )
            .route(
                "/billing/meter/get-user-resource-summary",
                post(|| async { axum::Json(json!({ "remaining": 50.0 })) }),
            )
            .route(
                "/v2/chat/completions",
                post(|headers: HeaderMap| async move {
                    let auth = headers["authorization"].to_str().unwrap_or("");
                    if auth == "Bearer fresh-1" {
                        (StatusCode::TOO_MANY_REQUESTS, "rate limited")
                    } else if auth == "Bearer tok-2" {
                        (StatusCode::OK, "ok-from-2")
                    } else {
                        (StatusCode::UNAUTHORIZED, "bad token")
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = WorkBuddyService::new(
            format!("http://{addr}"),
            "www.codebuddy.cn",
            PoolConfig::default(),
        );
        svc.pool.upsert(PoolAccount {
            id: "wb1".into(),
            access_token: "stale-1".into(),
            refresh_token: Some("rt-1".into()),
            expires_at_ms: Some(1500),
            credits: None,
            paused: false,
            disabled: false,
            exceeded: false,
            cooldown_until_ms: 0,
            last_used_ms: 1,
            in_flight: 0,
            fail_count: 0,
        });
        svc.pool.upsert(PoolAccount {
            id: "wb2".into(),
            access_token: "tok-2".into(),
            refresh_token: None,
            expires_at_ms: None,
            credits: Some(10.0),
            paused: false,
            disabled: false,
            exceeded: false,
            cooldown_until_ms: 0,
            last_used_ms: 2,
            in_flight: 0,
            fail_count: 0,
        });

        svc.fetch_resource_summary("wb1", "stale-1").await.unwrap();
        let (st, text, acct) = svc
            .send_chat(None, "glm-5", &json!({ "messages": [] }), 1000)
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(text, "ok-from-2");
        assert_eq!(acct, "wb2");
    }
}
