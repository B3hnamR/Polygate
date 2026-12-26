//! Standalone native Rust WorkBuddy pool orchestrator.
//! Reuses an isolated `PoolCoordinator` + `workbuddy_http::send` for token refresh,
//! billing summary reads, and multi-account failover without Bun.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_upstream::Sent;
use super::native_workbuddy_stream::{
    account_region, inspect_and_stream, is_exhausted_error, site_origin, split_region_model,
};
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::{Value, json};
use std::time::Duration;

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
        self.refresh_account_token_for_site(
            exit,
            account_id,
            refresh_token,
            access_token,
            &self.base_url,
            &self.domain,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn refresh_account_token_for_site(
        &self,
        exit: &Exit,
        account_id: &str,
        refresh_token: &str,
        access_token: &str,
        origin: &str,
        domain: &str,
        state_dir: Option<&std::path::Path>,
    ) -> Result<Value, String> {
        let site = super::native_wb_headers::site_for_hosts(origin, domain);
        let url = format!("{}/v2/plugin/auth/token/refresh", origin.trim_end_matches('/'));
        let req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::POST,
            &url,
        )?;
        let req = super::native_wb_headers::apply_refresh_headers(
            req,
            site,
            account_id,
            access_token,
            refresh_token,
        )
        .json(&serde_json::json!({}));
        let resp = req
            .send()
            .await
            .map_err(|e| format!("WorkBuddy refresh error: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Refresh HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        let d = doc.get("data").unwrap_or(&doc);
        if let Some(new_access) = d.get("accessToken").and_then(Value::as_str) {
            let new_refresh = d
                .get("refreshToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let exp = d
                .get("expiresIn")
                .map(|v| super::native_qw_wb_hubs::parse_relative_expiry_ms(Some(v), 86_400_000));
            self.pool.update_tokens(
                account_id,
                new_access.to_owned(),
                new_refresh.clone(),
                exp,
            );
            if let Some(dir) = state_dir {
                let _ = crate::storage::update_settings(dir, |s| {
                    if let Some(arr) = s
                        .get_mut("workbuddy")
                        .and_then(|w| w.get_mut("accounts"))
                        .and_then(Value::as_array_mut)
                        && let Some(obj) = arr
                            .iter_mut()
                            .find(|a| {
                                a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                    == Some(account_id)
                            })
                            .and_then(Value::as_object_mut)
                    {
                        obj.insert("token".into(), json!(new_access));
                        if let Some(r) = new_refresh {
                            obj.insert("refresh".into(), json!(r));
                        }
                        if let Some(e) = exp {
                            obj.insert("expires".into(), json!(e));
                        }
                    }
                    Ok::<_, ()>(())
                });
            }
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
        let site = super::native_wb_headers::site_for_hosts(&self.base_url, &self.domain);
        let url = format!("{}/billing/meter/get-user-resource-summary", self.base_url);
        let req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::POST,
            &url,
        )?;
        let req = super::native_wb_headers::apply_billing_headers(
            req,
            site,
            account_id,
            access_token,
            true,
        )
        .json(&json!({}));
        let resp = req
            .send()
            .await
            .map_err(|e| format!("WorkBuddy summary error: {e}"))?;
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_stream_via_exit(
        &self,
        exit: &Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        settings: &Value,
        timeout: Duration,
        now_ms: u64,
        state_dir: Option<&std::path::Path>,
    ) -> Result<Sent, String> {
        let (required_region, wire_model) = split_region_model(upstream_model);
        let conversation_hint = super::native_wb_headers::body_conversation_id(body);
        let chat_ids = super::native_wb_headers::ChatIds::new(
            conversation_hint.as_deref(),
            affinity_key,
        );
        let accts_json = settings
            .pointer("/workbuddy/accounts")
            .and_then(Value::as_array);
        let mut tried = Vec::new();
        let mut last_refusal: Option<(u16, String)> = None;
        let max_attempts = self.pool.config().max_attempts.max(1);
        let mut attempts_used = 0usize;

        while attempts_used < max_attempts {
            let Some(lease) = self.pool.scheduled("workbuddy",settings,upstream_model,affinity_key,&tried,now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let acct_meta = accts_json.and_then(|arr| {
                arr.iter().find(|a| {
                    a.get("id").or_else(|| a.get("uid")).and_then(Value::as_str)
                        == Some(acct_id.as_str())
                })
            });
            let site = acct_meta
                .and_then(|a| a.get("site"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(req_reg) = required_region
                && !site.is_empty()
                && account_region(site) != req_reg
            {
                drop(lease);
                tried.push(acct_id);
                continue;
            }
            attempts_used += 1;
            let (origin, domain) = site_origin(site)
                .map(|(o, d)| (o.to_owned(), d.to_owned()))
                .unwrap_or_else(|| (self.base_url.clone(), self.domain.clone()));
            let url = format!("{}/v2/chat/completions", origin.trim_end_matches('/'));

            let mut token = lease.account.access_token.clone();
            if lease
                .account
                .needs_refresh(now_ms, self.pool.config().refresh_lead_ms)
                && let Some(ref rt) = lease.account.refresh_token
                && let Ok(refreshed) = self
                    .refresh_account_token_for_site(
                        exit, &acct_id, rt, &token, &origin, &domain, state_dir,
                    )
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
                obj.insert("model".into(), Value::String(wire_model.to_owned()));
                obj.insert("stream".into(), Value::Bool(true));
            }

            let mut retried_auth = false;
            loop {
                let req = super::native_exit_resolver::request_for_exit(
                    &self.client,
                    exit,
                    reqwest::Method::POST,
                    &url,
                )?;
                let req = super::native_wb_headers::apply_chat_headers(
                    req, site, &acct_id, &token, &chat_ids,
                )
                .json(&payload);
                let resp = match tokio::time::timeout(timeout, req.send()).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(_)) | Err(_) => {
                        lease.finish_fail(502, false, 0, now_ms);
                        tried.push(acct_id);
                        break;
                    }
                };
                let status = resp.status().as_u16();
                super::native_retry::received(status,resp.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                if status == 401
                    && !retried_auth
                    && let Some(ref rt) = lease.account.refresh_token
                    && let Ok(refreshed) = self
                        .refresh_account_token_for_site(
                            exit, &acct_id, rt, &token, &origin, &domain, state_dir,
                        )
                        .await
                    && let Some(fresh) = refreshed
                        .get("accessToken")
                        .or_else(|| refreshed.get("data").and_then(|d| d.get("accessToken")))
                        .and_then(Value::as_str)
                {
                    token = fresh.to_owned();
                    retried_auth = true;
                    continue;
                }
                if status < 400 {
                    match inspect_and_stream(resp, lease, now_ms).await {
                        Ok(stream_body) => return Ok(Sent::Stream(stream_body, None)),
                        Err(reject) => {
                            let (st, text, lease) = *reject;
                            let exhausted = is_exhausted_error(st, &text);
                            lease.finish_fail(st, exhausted, 0, now_ms);
                            last_refusal = Some((st, text));
                            tried.push(acct_id);
                            break;
                        }
                    }
                }
                let text = resp.text().await.unwrap_or_default();
                let exhausted = is_exhausted_error(status, &text);
                lease.finish_fail(status, exhausted, 0, now_ms);
                last_refusal = Some((status, text));
                tried.push(acct_id);
                if !matches!(status, 401 | 402 | 403 | 429 | 500..=599) && !exhausted {
                    return Ok(Sent::Refused(status, last_refusal.unwrap().1));
                }
                break;
            }
        }
        if let Some((status, text)) = last_refusal {
            return Ok(Sent::Refused(status, text));
        }
        Err("No eligible WorkBuddy accounts available".to_owned())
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
                    super::native_retry::received(status,r.headers().get("retry-after").and_then(|v|v.to_str().ok()));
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

    #[tokio::test]
    async fn sends_x_domain_strips_region_and_streams_sse_with_failover() {
        use axum::http::header;
        use axum::response::IntoResponse;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v2/chat/completions",
            post(|headers: HeaderMap, body: axum::Json<Value>| async move {
                assert_eq!(headers["x-domain"], "www.workbuddy.ai");
                assert_eq!(headers["accept"], "application/json");
                assert_eq!(headers["x-agent-core"], "agent-cli");
                assert_eq!(headers["x-client-product"], "workbuddy-ai");
                assert_eq!(body["model"], "glm-5");
                let sse = if headers["authorization"] == "Bearer empty" {
                    "data: {\"type\":\"error\",\"error\":{\"message\":\"insufficient_credit\"}}\n\n"
                } else {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"wb-live\"}}]}\n\ndata: [DONE]\n\n"
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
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
        for (id, tok) in [("wb1", "empty"), ("wb2", "good")] {
            svc.pool.upsert(PoolAccount {
                id: id.into(),
                access_token: tok.into(),
                refresh_token: None,
                expires_at_ms: None,
                credits: Some(10.0),
                paused: false,
                disabled: false,
                exceeded: false,
                cooldown_until_ms: 0,
                last_used_ms: 0,
                in_flight: 0,
                fail_count: 0,
            });
        }
        let exit = Exit::Direct {};
        let sent = svc
            .send_stream_via_exit(
                &exit,
                None,
                "cn:glm-5",
                &json!({ "model": "workbuddy/cn:glm-5", "messages": [{ "role": "user", "content": "hi" }] }),
                &json!({}),
                Duration::from_secs(5),
                1000,
                None,
            )
            .await
            .unwrap();
        let Sent::Stream(body, _) = sent else {
            panic!("expected live stream");
        };
        let text = String::from_utf8(
            axum::body::to_bytes(body, 64 * 1024).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(text.contains("wb-live"));
        assert!(text.contains("[DONE]"));
    }
}
