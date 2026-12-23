//! Standalone native Rust Z.ai pool orchestrator with isolated `PoolCoordinator`,
//! edge circuit-breaker tracking, and multi-account failover without Bun.
#![allow(dead_code)]
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub struct ZaiService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
    edge_failures: AtomicU32,
    edge_open_until_ms: AtomicU64,
    next_send_ms: Mutex<HashMap<String, u64>>,
}

impl ZaiService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::new(),
            edge_failures: AtomicU32::new(0),
            edge_open_until_ms: AtomicU64::new(0),
            next_send_ms: Mutex::new(HashMap::new()),
        }
    }

    async fn pace_account(&self, acct_id: &str, gap_ms: u64) {
        if gap_ms == 0 {
            return;
        }
        let wait_ms = {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let Ok(mut map) = self.next_send_ms.lock() else {
                return;
            };
            let prev = map.get(acct_id).copied().unwrap_or(0);
            let scheduled = prev.max(now);
            map.insert(acct_id.to_owned(), scheduled.saturating_add(gap_ms));
            scheduled.saturating_sub(now)
        };
        if wait_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(wait_ms.min(30_000))).await;
        }
    }

    async fn refresh_workos_token(
        &self,
        exit: &super::compatible_exit::Exit,
        acct_id: &str,
        acct_meta: Option<&Value>,
        current_token: &str,
        refresh_token: &str,
    ) -> Option<String> {
        let refresh = refresh_token
            .trim()
            .strip_prefix("workos:")
            .unwrap_or(refresh_token.trim());
        let claims = super::native_zai_client::decode_jwt_claims(current_token);
        let client_id = acct_meta
            .and_then(|a| a.get("clientId"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| claims.get("client_id").and_then(Value::as_str))
            .unwrap_or("")
            .trim();
        if refresh.is_empty() || client_id.is_empty() {
            return None;
        }
        let issuer = acct_meta
            .and_then(|a| a.get("issuer"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| claims.get("iss").and_then(Value::as_str))
            .unwrap_or("https://auth.zcode-ai.com")
            .trim()
            .trim_end_matches('/');
        let root = issuer
            .rfind("/client_")
            .map_or(issuer, |idx| &issuer[..idx]);
        let url = format!("{root}/authenticate");
        let req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::POST,
            &url,
        )
        .ok()?;
        let resp = req
            .header("content-type", "application/json")
            .json(&json!({
                "client_id": client_id,
                "grant_type": "refresh_token",
                "refresh_token": refresh,
            }))
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let doc: Value = resp.json().await.ok()?;
        let fresh = doc
            .get("access_token")
            .or_else(|| doc.get("accessToken"))
            .and_then(Value::as_str)?
            .to_owned();
        let next_refresh = doc
            .get("refresh_token")
            .or_else(|| doc.get("refreshToken"))
            .and_then(Value::as_str)
            .map(|r| format!("workos:{r}"));
        self.pool
            .update_tokens(acct_id, fresh.clone(), next_refresh, None);
        Some(fresh)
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_messages_stream_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        chat_body: &Value,
        settings: &Value,
        timeout: std::time::Duration,
        now_ms: u64,
    ) -> Result<super::native_upstream::Sent, String> {
        if self.edge_is_open(now_ms) {
            return Err("Z.ai edge circuit breaker is open".to_owned());
        }
        let ver = super::native_zai_client::zai_client_version(settings);
        let url = format!("{}{}", self.base_url, super::native_zai_stream::MESSAGES_PATH);
        let mut tried = Vec::new();
        let mut last_refusal: Option<(u16, String)> = None;
        for _ in 0..self.pool.config().max_attempts {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let mut token = lease.account.access_token.clone();
            let acct_meta = settings
                .pointer("/zai/accounts")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(acct_id.as_str()))
                });
            let device_mid = acct_meta
                .and_then(|a| a.get("deviceMid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let session_id = affinity_key
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let payload = super::native_zai_stream::build_zai_body(
                chat_body,
                upstream_model,
                settings,
                &device_mid,
                &session_id,
            )?;
            let pace_ms = settings
                .pointer("/zai/minRequestGapMs")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let allow_refresh = settings
                .pointer("/zai/allowTokenRefresh")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut retried_auth = false;
            let mut overload_tries = 0usize;

            loop {
                self.pace_account(&acct_id, pace_ms).await;
                let headers = super::native_zai_stream::build_zai_headers(
                    &token,
                    &device_mid,
                    &ver,
                    &session_id,
                );
                let req = super::native_exit_resolver::request_for_exit(
                    &self.client,
                    exit,
                    reqwest::Method::POST,
                    &url,
                )?
                .headers(headers)
                .json(&payload);
                let response = match tokio::time::timeout(timeout, req.send()).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(_)) | Err(_) => {
                        lease.finish_fail(502, false, 0, now_ms);
                        tried.push(acct_id);
                        break;
                    }
                };
                let status = response.status().as_u16();
                let retry_ms = super::native_zai_stream::retry_after_ms(response.headers());
                let is_sse = response
                    .headers()
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
                self.record_edge_result(status, now_ms);
                if status == 401
                    && !retried_auth
                    && allow_refresh
                    && let Some(ref rt) = lease.account.refresh_token
                    && let Some(fresh) = self
                        .refresh_workos_token(exit, &acct_id, acct_meta, &token, rt)
                        .await
                {
                    token = fresh;
                    retried_auth = true;
                    continue;
                }
                if status < 400 && is_sse {
                    match super::native_zai_stream::inspect_and_stream(
                        response,
                        upstream_model.to_owned(),
                        lease,
                        now_ms,
                    )
                    .await
                    {
                        Ok(stream_body) => {
                            return Ok(super::native_upstream::Sent::Stream(stream_body, None));
                        }
                        Err(reject) => {
                            let (mapped, err_text, failed_lease) = *reject;
                            let (code, msg) =
                                super::native_zai_stream::parse_error(mapped, &err_text);
                            let exhausted =
                                super::native_zai_stream::is_quota(mapped, &code, &err_text);
                            let blocked = super::native_zai_stream::is_block(mapped, &code, &msg);
                            failed_lease.finish_fail(mapped, exhausted, retry_ms, now_ms);
                            tried.push(acct_id);
                            last_refusal = Some((mapped, err_text));
                            if !blocked
                                && !exhausted
                                && !matches!(mapped, 401 | 403 | 429 | 500..=599)
                            {
                                return Ok(super::native_upstream::Sent::Refused(
                                    mapped,
                                    last_refusal.unwrap().1,
                                ));
                            }
                            break;
                        }
                    }
                }
                let text = tokio::time::timeout(timeout, response.text())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                if status < 400 {
                    lease.finish_ok(now_ms);
                    return Ok(super::native_upstream::Sent::Stream(
                        axum::body::Body::from(super::native_reply::json_as_stream(&text)?),
                        None,
                    ));
                }
                let (code, msg) = super::native_zai_stream::parse_error(status, &text);
                if (status == 529 || super::native_zai_stream::is_overload(&code))
                    && overload_tries + 1 < super::native_zai_stream::OVERLOAD_ATTEMPTS
                {
                    let wait =
                        super::native_zai_stream::overload_backoff_ms(overload_tries, retry_ms);
                    overload_tries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    continue;
                }
                let exhausted = super::native_zai_stream::is_quota(status, &code, &text);
                let blocked = super::native_zai_stream::is_block(status, &code, &msg);
                lease.finish_fail(status, exhausted, retry_ms, now_ms);
                tried.push(acct_id);
                last_refusal = Some((status, msg.clone()));
                if !blocked && !exhausted && !matches!(status, 401 | 403 | 429 | 500..=599) {
                    return Ok(super::native_upstream::Sent::Refused(status, text));
                }
                break;
            }
        }
        if let Some((st, msg)) = last_refusal {
            return Ok(super::native_upstream::Sent::Refused(st, msg));
        }
        Err("No eligible Z.ai accounts available".to_owned())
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

    #[tokio::test]
    async fn streams_anthropic_messages_sse_and_rotates_on_inline_quota_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/zcode-plan/anthropic/v1/messages",
            post(|headers: HeaderMap, body: axum::Json<Value>| async move {
                assert_eq!(headers["anthropic-version"], "2023-06-01");
                assert_eq!(headers["x-zcode-agent"], "glm");
                assert!(headers.contains_key("x-device-mid"));
                assert!(headers["user-agent"].to_str().unwrap_or("").starts_with("ZCode/"));
                assert_eq!(body.0["model"], "glm-5.4");
                assert_eq!(body.0["stream"], true);
                assert!(body.0["metadata"]["user_id"].is_string());
                let sse = match headers["authorization"].to_str().unwrap_or("") {
                    "Bearer dry" => concat!(
                        "event: ping\ndata: {\"type\":\"ping\"}\n\n",
                        "event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"11113\",\"message\":\"quota reached\"}}\n\n"
                    ),
                    _ => concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":10}}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello zai\"}}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    ),
                };
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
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
        let sent = svc
            .send_messages_stream_via_exit(
                &crate::gateway::compatible_exit::Exit::Direct {},
                Some("sess-1"),
                "GLM-5.4",
                &json!({ "messages": [{ "role": "user", "content": "hi" }] }),
                &json!({ "zai": { "accounts": [{ "id": "z2", "deviceMid": "mid-test" }] } }),
                std::time::Duration::from_secs(5),
                10_000,
            )
            .await
            .unwrap();
        let crate::gateway::native_upstream::Sent::Stream(body, _) = sent else {
            panic!("expected live SSE stream");
        };
        let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        let out = String::from_utf8_lossy(&bytes);
        assert!(out.contains("\"hello zai\""), "got: {out}");
        assert!(out.contains("\"finish_reason\":\"stop\""), "got: {out}");
        assert!(out.contains("data: [DONE]"), "got: {out}");
        // Exhausted account z1 was marked out while z2 succeeded.
        assert_eq!(svc.pool.ready_count(10_000), 1);
    }

    #[tokio::test]
    async fn retries_once_after_reactive_401_workos_refresh() {
        use axum::http::header;
        use axum::response::IntoResponse;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{addr}");
        let app = Router::new()
            .route(
                "/authenticate",
                post(|| async {
                    axum::Json(json!({
                        "access_token": "fresh-tok",
                        "refresh_token": "rt-2"
                    }))
                }),
            )
            .route(
                "/zcode-plan/anthropic/v1/messages",
                post(|headers: HeaderMap| async move {
                    if headers["x-api-key"] == "stale-tok" {
                        return (StatusCode::UNAUTHORIZED, r#"{"error":{"type":"authentication_error","message":"expired"}}"#).into_response();
                    }
                    let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_r1\",\"role\":\"assistant\",\"content\":[]}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"refreshed-ok\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = ZaiService::new(format!("http://{addr}"), PoolConfig::default());
        svc.pool.upsert(PoolAccount {
            id: "z1".into(),
            access_token: "stale-tok".into(),
            refresh_token: Some("workos:rt-1".into()),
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
        let settings = json!({
            "zai": {
                "accounts": [{ "id": "z1", "clientId": "client_test", "issuer": issuer }]
            }
        });
        let sent = svc
            .send_messages_stream_via_exit(
                &crate::gateway::compatible_exit::Exit::Direct {},
                None,
                "glm-5",
                &json!({ "model": "zai/glm-5", "messages": [{ "role": "user", "content": "hi" }] }),
                &settings,
                std::time::Duration::from_secs(5),
                1000,
            )
            .await
            .unwrap();
        let crate::gateway::native_upstream::Sent::Stream(body, _) = sent else {
            panic!("expected stream after refresh");
        };
        let text = String::from_utf8(
            axum::body::to_bytes(body, 64 * 1024).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(text.contains("refreshed-ok"));
        assert!(text.contains("[DONE]"));
    }
}
