//! Standalone native Rust DeepAI pool orchestrator with isolated `PoolCoordinator`,
//! optional proof-token header forwarding, and multi-account failover without Bun.
#![allow(dead_code)]
use super::native_deepai_stream::{
    build_deepai_headers, build_outbound_body, deepai_model_url, inspect_and_stream,
    is_blocked_error, is_lane_error, is_quota_error, is_waf_html, retry_after_ms,
};
use super::native_upstream::Sent;
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::Value;
use std::time::Duration;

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
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_stream_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        group:&str,
        affinity_key: Option<&str>,
        upstream_model: &str,
        is_responses: bool,
        proof_token: Option<&str>,
        body: &Value,
        settings: &Value,
        timeout: Duration,
        now_ms: u64,
    ) -> Result<Sent, String> {
        let base_override = settings
            .pointer("/deepai/origin")
            .or_else(|| settings.pointer("/deepai/settings/origin"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .unwrap_or(&self.base_url);
        let endpoint = if is_responses {
            "/responses"
        } else {
            "/chat/completions"
        };
        let url = deepai_model_url(base_override, endpoint);
        let mut active_lane = settings
            .pointer("/deepai/lane")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                settings
                    .pointer("/deepai/settings/lane")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                settings
                    .pointer("/deepai/detectedLane")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or("9")
            .to_owned();
        let client_model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(upstream_model)
            .to_owned();
        let payload = build_outbound_body(upstream_model, body, is_responses);

        let mut tried = Vec::new();
        let mut lane_probed = false;
        let mut last_refusal: Option<(u16, String)> = None;
        let accts_json = settings
            .pointer("/deepai/accounts")
            .and_then(Value::as_array);
        let max_attempts = self.pool.config().max_attempts.max(1);

        for _ in 0..max_attempts {
            let Some(lease) = self.pool.acquire_matching(affinity_key,&tried,now_ms,|id|group.is_empty()||accts_json.is_some_and(|arr|arr.iter().any(|a|a["id"]==id&&in_group(a,group)))) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let token = lease.account.access_token.clone();
            let acct_meta = accts_json.and_then(|arr| {
                arr.iter()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(acct_id.as_str()))
            });
            let machine_id = acct_meta
                .and_then(|a| a.get("machineId"))
                .and_then(Value::as_str);
            let headers = build_deepai_headers(
                &token,
                &active_lane,
                machine_id,
                affinity_key,
                proof_token,
                None,
                false,
            );
            let req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &url,
            )?
            .headers(headers)
            .json(&payload);

            let resp = match tokio::time::timeout(timeout, req.send()).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) | Err(_) => {
                    lease.finish_fail(502, false, 0, now_ms);
                    tried.push(acct_id);
                    continue;
                }
            };
            let status = resp.status().as_u16();
            super::native_retry::received(status,resp.headers().get("retry-after").and_then(|v|v.to_str().ok()));
            if (300..400).contains(&status) {
                let msg = serde_json::json!({
                    "error": {
                        "type": "auth_required",
                        "code": "auth_required",
                        "message": format!("upstream redirected the request (status={status})"),
                    }
                })
                .to_string();
                lease.finish_fail(401, false, 0, now_ms);
                last_refusal = Some((401, msg));
                tried.push(acct_id);
                continue;
            }
            if status < 400 {
                match inspect_and_stream(resp, client_model.clone(), is_responses, lease, now_ms)
                    .await
                {
                    Ok(stream_body) => return Ok(Sent::Stream(stream_body, None)),
                    Err(reject) => {
                        let (st, text, lease) = *reject;
                        let exhausted = is_quota_error(st, &text);
                        let blocked = is_blocked_error(&text);
                        lease.finish_fail(if blocked { 403 } else { st }, exhausted || blocked, 0, now_ms);
                        last_refusal = Some((st, text));
                        tried.push(acct_id);
                        continue;
                    }
                }
            }
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let ra = retry_after_ms(resp.headers());
            let text = resp.text().await.unwrap_or_default();
            if is_waf_html(&ct, &text) {
                lease.finish_fail(502, false, 0, now_ms);
                last_refusal = Some((status, text));
                tried.push(acct_id);
                continue;
            }
            if is_lane_error(status, &text) && !lane_probed {
                lane_probed = true;
                if let Ok(detected) = self
                    .detect_lane_via_exit(exit, &token, &active_lane, Some(base_override))
                    .await
                    && detected != active_lane
                {
                    active_lane = detected;
                    drop(lease);
                    continue;
                }
            }
            let exhausted = is_quota_error(status, &text);
            let blocked = is_blocked_error(&text);
            lease.finish_fail(status, exhausted || blocked, ra, now_ms);
            last_refusal = Some((status, text));
            tried.push(acct_id);
            if !matches!(status, 401 | 402 | 403 | 409 | 429 | 500..=599) && !exhausted && !blocked {
                return Ok(Sent::Refused(status, last_refusal.unwrap().1));
            }
        }
        if let Some((status, text)) = last_refusal {
            return Ok(Sent::Refused(status, text));
        }
        Err("No eligible DeepAI accounts available".to_owned())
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
        let url = deepai_model_url(&self.base_url, "/chat/completions");
        let mut tried = Vec::new();
        for _ in 0..self.pool.config().max_attempts {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let token = lease.account.access_token.clone();
            let payload = build_outbound_body(upstream_model, body, false);
            let headers =
                build_deepai_headers(&token, "9", None, affinity_key, proof_token, None, false);
            let req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &url,
            )?
            .headers(headers)
            .json(&payload);
            match req.send().await {
                Ok(r) => {
                    let status = r.status().as_u16();
                    super::native_retry::received(status,r.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                    let ra = retry_after_ms(r.headers());
                    let text = r.text().await.unwrap_or_default();
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted = is_quota_error(status, &text);
                    let blocked = is_blocked_error(&text);
                    lease.finish_fail(status, exhausted || blocked, ra, now_ms);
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
        origin_override: Option<&str>,
    ) -> Result<String, String> {
        let base = origin_override
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .unwrap_or(&self.base_url);
        let url = deepai_model_url(base, "/models");
        let mut last_err = "All candidate lanes were rejected (426)".to_owned();
        for candidate in lane_candidates(current_lane) {
            let headers = build_deepai_headers(api_key, &candidate, None, None, None, None, false);
            let req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::GET,
                &url,
            )?
            .headers(headers)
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
        origin_override: Option<&str>,
    ) -> Result<Value, String> {
        let base = origin_override
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .unwrap_or(&self.base_url)
            .trim_end_matches('/');
        let url = format!("{base}/get_usage_summary");
        let headers = build_deepai_headers(api_key, lane, None, None, None, None, false);
        let req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::GET,
            &url,
        )?
        .headers(headers)
        .timeout(std::time::Duration::from_secs(20));
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        super::native_retry::received(status,resp.headers().get("retry-after").and_then(|v|v.to_str().ok()));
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

pub(super) fn in_group(account:&Value,group:&str)->bool{
 group.is_empty()||account["group"].as_str().filter(|v|!v.is_empty()).unwrap_or("default").eq_ignore_ascii_case(group)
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
    async fn login_redirect_never_replays_a_deepai_key() {
        use axum::{http::Uri, response::Redirect};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: axum::body::Bytes| {
            tx.send((uri.path().to_owned(), headers, body)).unwrap();
            async { Redirect::temporary("/login") }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        for (responses, path) in [(true, "responses"), (false, "chat/completions")] {
            let svc = DeepAiService::new(format!("http://{addr}"), PoolConfig::default());
            svc.pool.upsert(PoolAccount {
                id: "fixture".into(), access_token: "synthetic".into(), refresh_token: None,
                expires_at_ms: None, credits: None, paused: false, disabled: false,
                exceeded: false, cooldown_until_ms: 0, last_used_ms: 0, in_flight: 0, fail_count: 0,
            });
            let chat = json!({"model":"gpt-test","temperature":0.0,"messages":[]});
            let result = svc.send_stream_via_exit(
                &crate::gateway::compatible_exit::Exit::Direct {}, "", None, "gpt-test",
                responses, None, &chat,
                &json!({"deepai":{"lane":"10"}}), Duration::from_secs(3), 1000,
            ).await.unwrap();
            assert!(matches!(result, Sent::Refused(401, _)));
            let (actual, headers, body) = rx.try_recv().unwrap();
            let expected = build_outbound_body("gpt-test", &chat, responses);
            assert_eq!(body.as_ref(), serde_json::to_vec(&expected).unwrap());
            assert_eq!(actual, format!("/deepai_code/{path}"));
            assert_eq!(headers["api-key"], "synthetic");
            assert!(!headers.contains_key("x-pg-input"));
            assert!(rx.try_recv().is_err());
        }
        server.abort();
    }

    #[tokio::test]
    async fn forwards_proof_header_and_rotates_on_429() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/deepai_code/chat/completions",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["x-deepai-code-proof"], "proof-xyz");
                assert_eq!(headers["x-deepai-code-theos"], "9");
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
                "/deepai_code/models",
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
            .detect_lane_via_exit(&exit, "k-usage", "9", None)
            .await
            .unwrap();
        assert_eq!(lane, "11");
        let usage = svc
            .fetch_usage_via_exit(&exit, "k-usage", &lane, None)
            .await
            .unwrap();
        assert_eq!(usage["used"], 42);
    }

    #[tokio::test]
    async fn streams_responses_sse_and_rotates_on_inline_quota_error() {
        check_early_failure("too many requests today", true).await;
    }

    #[tokio::test]
    async fn deepai_fails_over_before_output_without_exhausting_transient_failure() {
        check_early_failure("upstream early fail", false).await;
    }

    async fn check_early_failure(message: &'static str, exhausted: bool) {
        use axum::http::header;
        use axum::response::IntoResponse;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/deepai_code/responses",
                post(move |headers: HeaderMap| async move {
                    assert_eq!(headers["x-deepai-code-theos"], "10");
                    let body = if headers["api-key"] == "k1" {
                        "data: {\"type\":\"response.created\"}\n\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"too many requests today\"}}}\n\n"
                    } else {
                        "data: {\"type\":\"response.created\"}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi \"}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"deepai\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}}\n\n"
                    };
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        body.replace("too many requests today", message),
                    )
                        .into_response()
                }),
            )
            .route(
                "/deepai_code/chat/completions",
                post(|headers: HeaderMap| async move {
                    assert_eq!(headers["x-deepai-code-theos"], "10");
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"direct-sse\"}}]}\n\ndata: [DONE]\n\n";
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        sse,
                    )
                        .into_response()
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
        let settings = json!({ "deepai": { "lane": "10" } });
        let exit = crate::gateway::compatible_exit::Exit::Direct {};
        let sent = svc
            .send_stream_via_exit(
                &exit,
                "",
                None,
                "gpt-test",
                true,
                None,
                &json!({ "model": "deepai/gpt-test", "messages": [{ "role": "user", "content": "hi" }] }),
                &settings,
                Duration::from_secs(5),
                1000,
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
        assert!(text.contains("\"content\":\"hi \""));
        assert!(text.contains("\"content\":\"deepai\""));
        assert!(text.contains("[DONE]"));

        let first = svc.pool.test_account("d1").unwrap();
        let second = svc.pool.test_account("d2").unwrap();
        assert_eq!(first.fail_count, 1);
        assert_eq!(first.exceeded, exhausted);
        assert_eq!(second.fail_count, 0);
        assert_eq!(second.last_used_ms, 1000);
        assert_eq!(svc.pool.in_flight_total(), 0);
        assert!(!text.contains(message));

        let sent2 = svc
            .send_stream_via_exit(
                &exit,
                "",
                None,
                "glm-5.3-flash",
                false,
                None,
                &json!({ "model": "deepai/glm-5.3-flash", "messages": [{ "role": "user", "content": "hi" }] }),
                &settings,
                Duration::from_secs(5),
                2000,
            )
            .await
            .unwrap();
        let Sent::Stream(body2, _) = sent2 else {
            panic!("expected passthrough stream");
        };
        let text2 = String::from_utf8(
            axum::body::to_bytes(body2, 64 * 1024).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(text2.contains("direct-sse"));
        assert!(text2.contains("[DONE]"));
    }
}
