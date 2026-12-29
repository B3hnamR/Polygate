//! Standalone native Rust Freebuff pool orchestrator with isolated `PoolCoordinator`,
//! catalog caching, wallet balance updates, and bearer chat failover without Bun.
#![allow(dead_code)]
use super::native_freebuff_stream::{
    CHAT_PATH, WEB_HOST, build_bearer_chat_headers, build_chat_payload, build_web_headers,
    device_signature_headers, gravity_context_for_cookie, inspect_and_stream, is_gzip_refusal,
    is_quota_error, maybe_gzip, normalize_codebuff_base, now_epoch_ms,
};
use super::native_upstream::Sent;
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use serde_json::{Value, json};
use std::sync::RwLock;
use std::time::Duration;

#[derive(Default, Clone)]
pub struct AdsRuntime {
    pub requests: u64,
    pub impressions_confirmed: u64,
    pub last_error: Option<String>,
}

#[derive(Default, Clone)]
pub struct DeviceWorkerRuntime {
    pub running: bool,
    pub state: String,
    pub started_at: u64,
    pub cwd: String,
    pub session_id_masked: String,
    pub operations_handled: u64,
    pub last_event_at: u64,
    pub last_error: String,
}

#[derive(Default)]
struct CatalogCache {
    generation: u64,
    models: Vec<String>,
    document: Option<Value>,
}

pub struct FreebuffService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
    catalog: RwLock<CatalogCache>,
    ads: RwLock<AdsRuntime>,
    device_worker: RwLock<DeviceWorkerRuntime>,
}

impl FreebuffService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: normalize_codebuff_base(&base_url.into()),
            client: reqwest::Client::new(),
            catalog: RwLock::default(),
            ads: RwLock::new(AdsRuntime::default()),
            device_worker: RwLock::new(DeviceWorkerRuntime {
                state: "stopped".to_owned(),
                ..Default::default()
            }),
        }
    }

    pub fn cached_models(&self) -> Vec<String> {
        self.catalog
            .read()
            .map(|g| g.models.clone())
            .unwrap_or_default()
    }

    pub fn cached_catalog(&self) -> Option<Value> {
        self.catalog.read().ok().and_then(|g| g.document.clone())
    }

    pub fn record_ad_result(&self, confirmed: bool, error: Option<String>) {
        if let Ok(mut g) = self.ads.write() {
            g.requests = g.requests.saturating_add(1);
            if confirmed {
                g.impressions_confirmed = g.impressions_confirmed.saturating_add(1);
            }
            g.last_error = error;
        }
    }

    pub fn ads_runtime(&self) -> AdsRuntime {
        self.ads.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_device_worker(&self, next: DeviceWorkerRuntime) {
        if let Ok(mut g) = self.device_worker.write() {
            *g = next;
        }
    }

    pub fn device_worker_runtime(&self) -> DeviceWorkerRuntime {
        self.device_worker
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
        self.refresh_catalog_with_settings(exit, access_token, &json!({}), |_| Ok(()))
            .await
    }

    pub(super) async fn refresh_catalog_with_settings(
        &self,
        exit: &super::compatible_exit::Exit,
        access_token: &str,
        settings: &Value,
        publish: impl FnOnce(&[String]) -> Result<(), String>,
    ) -> Result<Vec<String>, String> {
        let generation = {
            let mut cache = self
                .catalog
                .write()
                .map_err(|_| "Catalog cache unavailable")?;
            cache.generation = cache.generation.wrapping_add(1);
            cache.generation
        };
        let base = settings
            .pointer("/freebuff/baseUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(normalize_codebuff_base)
            .unwrap_or_else(|| self.base_url.clone());
        let path = "/api/v1/freebuff/models";
        let url = format!("{base}{path}");
        let mut req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::GET,
            &url,
        )?
        .bearer_auth(access_token)
        .header("x-codebuff-api-key", access_token)
        .header("x-freebuff-catalog-protocol", "1")
        .header("x-freebuff-client", "cli");
        for (k, v) in device_signature_headers(settings, "GET", path, b"", now_epoch_ms(), None) {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Catalog HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        let now = now_epoch_ms();
        let document = super::native_freebuff_catalog::parse_v1_catalog(&doc);
        let ids = if let Some(cat) = &document {
            super::native_freebuff_catalog::extract_catalog_model_ids(cat, now)
        } else {
            doc.get("data")
                .or_else(|| doc.get("models"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .ok_or("Malformed Freebuff catalog")?
        };
        let mut cache = self
            .catalog
            .write()
            .map_err(|_| "Catalog cache unavailable")?;
        if cache.generation != generation {
            return Err("Freebuff catalog refresh superseded".into());
        }
        publish(&ids)?;
        cache.document = document;
        cache.models = ids.clone();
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_stream_via_exit(
        &self,
        exit: &super::compatible_exit::Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        settings: &Value,
        timeout: Duration,
        now_ms: u64,
    ) -> Result<Sent, String> {
        let base_raw = settings
            .pointer("/freebuff/baseUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.base_url);
        let base = normalize_codebuff_base(base_raw);
        let url = format!("{base}{CHAT_PATH}");
        let accts_json = settings
            .pointer("/freebuff/accounts")
            .and_then(Value::as_array);
        let mut tried = Vec::new();
        let mut last_refusal: Option<(u16, String)> = None;

        for _ in 0..self.pool.config().max_attempts.max(1) {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let token = lease.account.access_token.clone();
            let acct_meta = accts_json.and_then(|arr| {
                arr.iter()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(acct_id.as_str()))
            });
            let is_cookie = acct_meta
                .and_then(|a| a.get("kind"))
                .and_then(Value::as_str)
                == Some("cookie")
                || acct_meta
                    .and_then(|a| a.get("cookie"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                    && acct_meta
                        .and_then(|a| a.get("token"))
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty());
            if is_cookie {
                let cookie = acct_meta
                    .and_then(|a| a.get("cookie"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&token);
                let web_base = settings
                    .pointer("/freebuff/webHost")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(WEB_HOST)
                    .trim_end_matches('/');
                let web_url = format!("{web_base}/api/chat/stream");
                let content = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().rev().find_map(|m| {
                            if m.get("role").and_then(Value::as_str) == Some("user") {
                                m.get("content").and_then(Value::as_str)
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or("");
                let web_payload = json!({
                    "threadId": body.get("threadId").cloned().unwrap_or(Value::Null),
                    "content": content,
                    "model": upstream_model,
                    "reasoningEffort": body.get("reasoning_effort").cloned().unwrap_or(Value::Null),
                    "gravity": gravity_context_for_cookie(cookie),
                    "images": [],
                    "attachments": [],
                });
                let web_req = super::native_exit_resolver::request_for_exit(
                    &self.client,
                    exit,
                    reqwest::Method::POST,
                    &web_url,
                )?
                .headers(build_web_headers(cookie, true))
                .json(&web_payload);
                match tokio::time::timeout(timeout, web_req.send()).await {
                    Ok(Ok(r)) if r.status().is_success() => {
                        match inspect_and_stream(r, lease, now_ms).await {
                            Ok(stream_body) => return Ok(Sent::Stream(stream_body, None)),
                            Err(reject) => {
                                let (st, text, lease) = *reject;
                                let exhausted = is_quota_error(st, &text);
                                lease.finish_fail(st, exhausted, 0, now_ms);
                                last_refusal = Some((st, text));
                                tried.push(acct_id);
                                continue;
                            }
                        }
                    }
                    Ok(Ok(r)) => {
                        let status = r.status().as_u16();
                        super::native_retry::received(status,r.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                        let text = r.text().await.unwrap_or_default();
                        let exhausted = is_quota_error(status, &text);
                        lease.finish_fail(status, exhausted, 0, now_ms);
                        last_refusal = Some((status, text));
                        tried.push(acct_id);
                        if !matches!(status, 401 | 402 | 403 | 429 | 500..=599) && !exhausted {
                            return Ok(Sent::Refused(status, last_refusal.unwrap().1));
                        }
                        continue;
                    }
                    Ok(Err(_)) | Err(_) => {
                        lease.finish_fail(502, false, 0, now_ms);
                        tried.push(acct_id);
                        continue;
                    }
                }
            }
            let user_id = acct_meta
                .and_then(|a| a.get("userId").or_else(|| a.get("uid")))
                .and_then(Value::as_str);
            let instance_id = acct_meta
                .and_then(|a| a.get("instanceId"))
                .and_then(Value::as_str);
            let fetch_id = acct_meta
                .and_then(|a| a.get("catalogFetchId"))
                .and_then(Value::as_str);
            let effort = body.get("reasoning_effort").and_then(Value::as_str);

            let payload = build_chat_payload(upstream_model, body, settings, instance_id, effort);
            let plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let headers = build_bearer_chat_headers(
                &token,
                settings,
                user_id,
                fetch_id,
                &plain,
                now_epoch_ms(),
            );

            let mut resp_opt = None;
            if let Some(gz) = maybe_gzip(&plain, settings) {
                let mut gz_headers = headers.clone();
                gz_headers.insert(
                    reqwest::header::CONTENT_ENCODING,
                    reqwest::header::HeaderValue::from_static("gzip"),
                );
                let req = super::native_exit_resolver::request_for_exit(
                    &self.client,
                    exit,
                    reqwest::Method::POST,
                    &url,
                )?
                .headers(gz_headers)
                .body(gz);
                match tokio::time::timeout(timeout, req.send()).await {
                    Ok(Ok(r)) => {
                        if r.status().as_u16() == 400 {
                            let text = r.text().await.unwrap_or_default();
                            if !is_gzip_refusal(400, &text) {
                                lease.finish_fail(400, false, 0, now_ms);
                                return Ok(Sent::Refused(400, text));
                            }
                            // Fall through to plain JSON retry.
                        } else {
                            resp_opt = Some(r);
                        }
                    }
                    Ok(Err(_)) | Err(_) => {
                        lease.finish_fail(502, false, 0, now_ms);
                        tried.push(acct_id);
                        continue;
                    }
                }
            }

            let resp = match resp_opt {
                Some(r) => r,
                None => {
                    let req = super::native_exit_resolver::request_for_exit(
                        &self.client,
                        exit,
                        reqwest::Method::POST,
                        &url,
                    )?
                    .headers(headers)
                    .body(plain);
                    match tokio::time::timeout(timeout, req.send()).await {
                        Ok(Ok(r)) => r,
                        Ok(Err(_)) | Err(_) => {
                            lease.finish_fail(502, false, 0, now_ms);
                            tried.push(acct_id);
                            continue;
                        }
                    }
                }
            };

            let status = resp.status().as_u16();

            super::native_retry::received(status,resp.headers().get("retry-after").and_then(|v|v.to_str().ok()));
            if status < 400 {
                match inspect_and_stream(resp, lease, now_ms).await {
                    Ok(stream_body) => return Ok(Sent::Stream(stream_body, None)),
                    Err(reject) => {
                        let (st, text, lease) = *reject;
                        let exhausted = is_quota_error(st, &text);
                        lease.finish_fail(st, exhausted, 0, now_ms);
                        last_refusal = Some((st, text));
                        tried.push(acct_id);
                        continue;
                    }
                }
            }
            let text = resp.text().await.unwrap_or_default();
            let exhausted = is_quota_error(status, &text);
            lease.finish_fail(status, exhausted, 0, now_ms);
            last_refusal = Some((status, text));
            tried.push(acct_id);
            if !matches!(status, 401 | 402 | 403 | 429 | 500..=599) && !exhausted {
                return Ok(Sent::Refused(status, last_refusal.unwrap().1));
            }
        }
        if let Some((status, text)) = last_refusal {
            return Ok(Sent::Refused(status, text));
        }
        Err("No eligible Freebuff accounts available".to_owned())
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
                    super::native_retry::received(status,r.headers().get("retry-after").and_then(|v|v.to_str().ok()));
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

    #[tokio::test]
    async fn sends_metadata_signed_headers_and_streams_sse_with_failover() {
        use axum::http::header;
        use axum::response::IntoResponse;
        use ring::signature::{Ed25519KeyPair, KeyPair};

        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pub_hex: String = pair
            .public_key()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let priv_hex: String = pkcs8.as_ref().iter().map(|b| format!("{b:02x}")).collect();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/api/v1/chat/completions",
            post(|headers: HeaderMap, body: axum::Json<Value>| async move {
                assert_eq!(headers["x-freebuff-sse-gzip-recovery"], "1");
                assert_eq!(headers["x-freebuff-client-version"], "0.2.39");
                assert!(headers.get("x-freebuff-env").is_none());
                assert!(headers.get("x-freebuff-device-sig").is_some());
                assert_eq!(body["codebuff_metadata"]["cost_mode"], "free");
                assert_eq!(body["codebuff_metadata"]["surface"], "cli");
                let sse = if headers["authorization"] == "Bearer empty" {
                    "data: {\"type\":\"error\",\"error\":\"insufficient_freebucks\"}\n\n"
                } else {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"fb-live\"}}]}\n\ndata: [DONE]\n\n"
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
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
        let settings = json!({
            "freebuff": {
                "deviceKey": {
                    "publicKey": pub_hex,
                    "privatePkcs8Hex": priv_hex,
                }
            }
        });
        let exit = crate::gateway::compatible_exit::Exit::Direct {};
        let sent = svc
            .send_stream_via_exit(
                &exit,
                None,
                "deepseek/deepseek-v4-flash",
                &json!({ "model": "freebuff/deepseek", "messages": [{ "role": "user", "content": "hi" }] }),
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
        assert!(text.contains("fb-live"));
        assert!(text.contains("[DONE]"));
    }
}
