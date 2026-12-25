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

const DEFAULT_WORKOS_ISSUER: &str = "https://api.workos.com/user_management";

fn looks_like_html_body(content_type: &str, body: &str) -> bool {
    if content_type.to_ascii_lowercase().contains("text/html") {
        return true;
    }
    let lead = body.trim_start();
    let lower_prefix: String = lead.chars().take(64).collect::<String>().to_ascii_lowercase();
    lower_prefix.starts_with("<!doctype html") || lower_prefix.starts_with("<html")
}

impl ZaiService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client,
            edge_failures: AtomicU32::new(0),
            edge_open_until_ms: AtomicU64::new(0),
            next_send_ms: Mutex::new(HashMap::new()),
        }
    }

    pub fn breaker_snapshot(&self, now_ms: u64) -> Value {
        let open_until = self.edge_open_until_ms.load(Ordering::Relaxed);
        json!({
            "open": open_until > now_ms,
            "failures": self.edge_failures.load(Ordering::Relaxed),
            "openUntil": if open_until > now_ms { open_until } else { 0 },
        })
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn refresh_workos_token_with_persist(
        &self,
        exit: &super::compatible_exit::Exit,
        acct_id: &str,
        acct_meta: Option<&Value>,
        current_token: &str,
        refresh_token: &str,
        state_dir: Option<&std::path::Path>,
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
            .unwrap_or("")
            .trim()
            .trim_end_matches('/');
        let mut roots: Vec<String> = Vec::new();
        if !issuer.is_empty() {
            let stripped = issuer
                .rfind("/client_")
                .map_or(issuer, |idx| &issuer[..idx]);
            roots.push(stripped.to_owned());
            if stripped != issuer {
                roots.push(issuer.to_owned());
            }
        }
        if !roots.iter().any(|r| r == DEFAULT_WORKOS_ISSUER) {
            roots.push(DEFAULT_WORKOS_ISSUER.to_owned());
        }
        let mut resp_opt = None;
        for root in &roots {
            let url = format!("{root}/authenticate");
            let Ok(req) = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &url,
            ) else {
                continue;
            };
            let Ok(r) = req
                .header("content-type", "application/json")
                .json(&json!({
                    "client_id": client_id,
                    "grant_type": "refresh_token",
                    "refresh_token": refresh,
                }))
                .timeout(std::time::Duration::from_secs(20))
                .send()
                .await
            else {
                return None;
            };
            if r.status().as_u16() != 404 {
                resp_opt = Some(r);
                break;
            }
        }
        let resp = resp_opt?;
        let st = resp.status().as_u16();
        if matches!(st, 400 | 401 | 403) {
            self.pool.clear_refresh_token(acct_id);
            if let Some(dir) = state_dir {
                let _ = crate::storage::update_settings(dir, |s| {
                    if let Some(obj) = s
                        .get_mut("zai")
                        .and_then(|z| z.get_mut("accounts"))
                        .and_then(Value::as_array_mut)
                        .and_then(|arr| {
                            arr.iter_mut()
                                .find(|a| a.get("id").and_then(Value::as_str) == Some(acct_id))
                        })
                        .and_then(Value::as_object_mut)
                    {
                        obj.remove("refreshToken");
                    }
                    Ok::<_, ()>(())
                });
            }
            return None;
        }
        if !resp.status().is_success() {
            return None;
        }
        let doc: Value = resp.json().await.ok()?;
        let raw_tok = doc
            .get("access_token")
            .or_else(|| doc.get("accessToken"))
            .and_then(Value::as_str)?;
        let fresh_claims = super::native_zai_client::decode_jwt_claims(raw_tok);
        let ident = fresh_claims
            .get("user_id")
            .or_else(|| fresh_claims.get("sub"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !ident.is_empty() && !ident.eq_ignore_ascii_case(acct_id) {
            return None;
        }
        let fresh = if raw_tok.starts_with("workos:") {
            raw_tok.to_owned()
        } else {
            format!("workos:{raw_tok}")
        };
        let exp_ms = fresh_claims
            .get("exp")
            .and_then(Value::as_u64)
            .map(|e| e.saturating_mul(1000));
        let next_refresh_raw = doc
            .get("refresh_token")
            .or_else(|| doc.get("refreshToken"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(refresh)
            .to_owned();
        let next_refresh = Some(format!("workos:{next_refresh_raw}"));
        self.pool
            .update_tokens(acct_id, fresh.clone(), next_refresh, exp_ms);
        if let Some(dir) = state_dir {
            let fresh_c = fresh.clone();
            let rt_c = next_refresh_raw.clone();
            let cid_c = client_id.to_owned();
            let _ = crate::storage::update_settings(dir, |s| {
                if let Some(obj) = s
                    .get_mut("zai")
                    .and_then(|z| z.get_mut("accounts"))
                    .and_then(Value::as_array_mut)
                    .and_then(|arr| {
                        arr.iter_mut()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(acct_id))
                    })
                    .and_then(Value::as_object_mut)
                {
                    obj.insert("token".into(), json!(fresh_c));
                    obj.insert("refreshToken".into(), json!(rt_c));
                    obj.insert("clientId".into(), json!(cid_c));
                    if let Some(em) = exp_ms {
                        obj.insert("expiresAt".into(), json!(em));
                    }
                    obj.remove("problem");
                    obj.remove("authStrikes");
                    obj.remove("quotaStrikes");
                    obj.insert("cooldownUntil".into(), json!(0));
                }
                Ok::<_, ()>(())
            });
        }
        Some(fresh)
    }

    pub fn edge_is_open(&self, now_ms: u64) -> bool {
        self.edge_open_until_ms.load(Ordering::Relaxed) > now_ms
    }

    pub fn reset_edge_breaker(&self) {
        self.edge_failures.store(0, Ordering::Relaxed);
        self.edge_open_until_ms.store(0, Ordering::Relaxed);
    }

    fn record_edge_result(&self, status: u16, content_type: &str, body: &str, now_ms: u64) {
        if status <= 400 && !super::native_zai_stream::looks_like_edge_block(body, status)
            || status == 404
        {
            self.edge_failures.store(0, Ordering::Relaxed);
            self.edge_open_until_ms.store(0, Ordering::Relaxed);
        } else if super::native_zai_stream::looks_like_edge_block(body, status) {
            self.edge_failures.fetch_add(1, Ordering::Relaxed);
            self.edge_open_until_ms
                .store(now_ms.saturating_add(60_000), Ordering::Relaxed);
        } else if matches!(status, 403 | 503 | 520 | 522)
            && looks_like_html_body(content_type, body)
        {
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
        state_dir: Option<&std::path::Path>,
    ) -> Result<super::native_upstream::Sent, String> {
        use super::native_zai_stream as zs;
        if self.edge_is_open(now_ms) {
            return Err("Z.ai edge circuit breaker is open".to_owned());
        }
        let ver = super::native_zai_client::zai_client_version(settings);
        let base = zs::resolve_base_url(&self.base_url, settings);
        let url = format!("{base}{}", zs::MESSAGES_PATH);
        let pool_mode = settings
            .pointer("/zai/poolMode")
            .and_then(Value::as_str)
            .unwrap_or("pool");
        let active_id = settings
            .pointer("/zai/active")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let max_tries = if pool_mode == "single" && active_id.is_some() {
            1
        } else {
            zs::zai_setting(settings, "maxAttempts")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 20) as usize)
                .unwrap_or_else(|| self.pool.config().max_attempts)
        };
        let cooldown_ms = zs::zai_setting(settings, "cooldownSec")
            .and_then(Value::as_u64)
            .unwrap_or(30)
            .saturating_mul(1_000)
            .max(1_000);
        let blocked_cooldown_ms = zs::zai_setting(settings, "blockedModelCooldownSec")
            .and_then(Value::as_u64)
            .unwrap_or(900)
            .saturating_mul(1_000)
            .max(5_000);
        let refresh_lead_ms = zs::zai_setting(settings, "refreshLeadSec")
            .and_then(Value::as_u64)
            .unwrap_or(600)
            .saturating_mul(1_000);
        let allow_refresh = zs::zai_setting(settings, "allowTokenRefresh")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut tried = Vec::new();
        let mut last_refusal: Option<(u16, String)> = None;
        for _ in 0..max_tries {
            let lease_opt = if pool_mode == "single"
                && let Some(aid) = active_id
            {
                self.pool.acquire_only(aid, now_ms)
            } else {
                self.pool
                    .scheduled("zai", settings, upstream_model, affinity_key, &tried, now_ms)
            };
            let Some(lease) = lease_opt else {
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
            let mut retried_auth = false;
            if allow_refresh
                && lease.account.needs_refresh(now_ms, refresh_lead_ms)
                && let Some(ref rt) = lease.account.refresh_token
                && let Some(fresh) = self
                    .refresh_workos_token_with_persist(exit, &acct_id, acct_meta, &token, rt, state_dir)
                    .await
            {
                token = fresh;
                retried_auth = true;
            }
            if pool_mode == "single"
                && let Some(meta) = acct_meta
            {
                if let Some(p) = meta.get("problem").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return Ok(super::native_upstream::Sent::Refused(503, p.to_owned()));
                }
                if meta.get("blocked").and_then(|b| b.get(upstream_model)).is_some_and(|v| !v.is_null()) {
                    return Ok(super::native_upstream::Sent::Refused(
                        503,
                        format!("Z.ai account is blocked for {upstream_model}."),
                    ));
                }
                let ex_until = meta
                    .get("exhausted")
                    .and_then(|e| e.get(upstream_model))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if ex_until > now_ms {
                    return Ok(super::native_upstream::Sent::Refused(
                        429,
                        format!("Z.ai account has no {upstream_model} quota left."),
                    ));
                }
                let exp = if retried_auth {
                    0
                } else {
                    lease.account.expires_at_ms.unwrap_or(0)
                };
                if exp > 0 && exp <= now_ms {
                    return Ok(super::native_upstream::Sent::Refused(
                        503,
                        "The token of the active Z.ai account has expired.".to_owned(),
                    ));
                }
            }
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
            let payload = zs::build_zai_body(chat_body, upstream_model, settings, &device_mid, &session_id)?;
            let mut overload_tries = 0usize;
            let other_model_quota = acct_meta
                .and_then(|m| m.get("quotas"))
                .and_then(Value::as_object)
                .is_some_and(|qs| {
                    qs.iter().any(|(k, b)| {
                        k != upstream_model
                            && b.get("remaining").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    })
                });

            loop {
                let pace_ms = zs::zai_pacing_gap_ms(settings, pool_mode);
                self.pace_account(&acct_id, pace_ms).await;
                let headers = zs::build_zai_headers(&token, &ver, &session_id, None);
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
                super::native_retry::received(status,response.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                let retry_ms = zs::retry_after_ms(response.headers());
                let ctype = response
                    .headers()
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let is_sse = ctype.to_ascii_lowercase().contains("text/event-stream");
                if status < 400 && is_sse {
                    self.record_edge_result(status, &ctype, "", now_ms);
                    match zs::inspect_and_stream(response, upstream_model.to_owned(), lease, now_ms).await {
                        Ok(stream_body) => {
                            return Ok(super::native_upstream::Sent::Stream(stream_body, None));
                        }
                        Err(reject) => {
                            let (mapped, err_text, failed_lease) = *reject;
                            let (code, msg) = zs::parse_error(mapped, &err_text);
                            let exhausted = zs::is_quota(mapped, &code, &err_text);
                            let blocked = zs::is_block(mapped, &code, &msg);
                            let suspended = blocked && zs::is_suspended_account(&msg);
                            if let Some(dir) = state_dir {
                                zs::persist_account_outcome(dir, &acct_id, upstream_model, mapped, &code, &msg, cooldown_ms, blocked_cooldown_ms, retry_ms, now_ms);
                            }
                            let mark_ex = exhausted && !(state_dir.is_some() && other_model_quota);
                            failed_lease.finish_fail(mapped, mark_ex, retry_ms, now_ms);
                            if suspended && let Some(dir) = state_dir && let Some(snap) = crate::storage::load_settings(dir) {
                                super::account_store::sync_into_pool(&snap, "zai", &self.pool);
                            }
                            tried.push(acct_id);
                            last_refusal = Some((mapped, err_text));
                            if !blocked && !exhausted && !matches!(mapped, 401 | 403 | 429 | 500..=599) {
                                return Ok(super::native_upstream::Sent::Refused(mapped, last_refusal.unwrap().1));
                            }
                            break;
                        }
                    }
                }
                if status == 401
                    && !retried_auth
                    && allow_refresh
                    && let Some(ref rt) = lease.account.refresh_token
                    && let Some(fresh) = self
                        .refresh_workos_token_with_persist(exit, &acct_id, acct_meta, &token, rt, state_dir)
                        .await
                {
                    token = fresh;
                    retried_auth = true;
                    continue;
                }
                let text = tokio::time::timeout(timeout, response.text())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                self.record_edge_result(status, &ctype, &text, now_ms);
                if zs::looks_like_edge_block(&text, status) {
                    lease.finish_fail(503, false, 35_000, now_ms);
                    return Ok(super::native_upstream::Sent::Refused(
                        503,
                        "Upstream edge block (IP-wide): requests would be rejected for every Z.ai account; retry shortly.".to_owned(),
                    ));
                }
                let (code, msg) = zs::parse_error(status, &text);
                let eff_status = if status < 400 {
                    zs::map_inline_error_status(&code, &msg)
                } else {
                    status
                };
                if (eff_status == 529 || zs::is_overload(&code))
                    && overload_tries + 1 < zs::OVERLOAD_ATTEMPTS
                {
                    let wait = zs::overload_backoff_ms(overload_tries, retry_ms);
                    overload_tries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    continue;
                }
                let exhausted = zs::is_quota(eff_status, &code, &text);
                let blocked = zs::is_block(eff_status, &code, &msg);
                let suspended = blocked && zs::is_suspended_account(&msg);
                if let Some(dir) = state_dir {
                    zs::persist_account_outcome(dir, &acct_id, upstream_model, eff_status, &code, &msg, cooldown_ms, blocked_cooldown_ms, retry_ms, now_ms);
                }
                let mark_ex = exhausted && !(state_dir.is_some() && other_model_quota);
                lease.finish_fail(eff_status, mark_ex, retry_ms, now_ms);
                if suspended && let Some(dir) = state_dir && let Some(snap) = crate::storage::load_settings(dir) {
                    super::account_store::sync_into_pool(&snap, "zai", &self.pool);
                }
                tried.push(acct_id);
                last_refusal = Some((eff_status, msg.clone()));
                if !blocked && !exhausted && !matches!(eff_status, 401 | 403 | 429 | 500..=599) {
                    return Ok(super::native_upstream::Sent::Refused(eff_status, text));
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
                    super::native_retry::received(status,r.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                    let ctype = r
                        .headers()
                        .get(axum::http::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    let text = r.text().await.unwrap_or_default();
                    self.record_edge_result(status, &ctype, &text, now_ms);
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

        // JSON 403 must NOT trip the HTML edge circuit breaker.
        for _ in 0..3 {
            svc.record_edge_result(403, "application/json", r#"{"error":"denied"}"#, 2000);
        }
        assert!(!svc.edge_is_open(2000));
        // Repeated HTML 403 edge blocks DO trip the breaker.
        for _ in 0..3 {
            svc.record_edge_result(403, "text/html", "<html>cf block</html>", 2000);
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
                assert!(!headers.contains_key("x-device-mid"));
                assert_ne!(headers["x-os-version"], "windows");
                assert!(headers["user-agent"].to_str().unwrap_or("").starts_with("ZCode/"));
                assert_eq!(body.0["model"], "glm-5.4");
                assert_eq!(body.0["stream"], true);
                let uid = body.0["metadata"]["user_id"].as_str().unwrap_or("");
                assert!(uid.contains("device_id"), "got uid: {uid}");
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
                &json!({ "zai": { "accounts": [{ "id": "z1" }, { "id": "z2", "deviceMid": "mid-test" }] } }),
                std::time::Duration::from_secs(5),
                10_000,
                None,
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
                None,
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

    #[tokio::test]
    async fn rotates_on_json_200_quota_and_405_block_and_persists_caps() {
        use axum::response::IntoResponse;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/zcode-plan/anthropic/v1/messages",
            post(|headers: HeaderMap| async move {
                match headers["authorization"].to_str().unwrap_or("") {
                    "Bearer json-dry" => (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        r#"{"error":{"code":"11113","message":"quota exceeded"}}"#,
                    )
                        .into_response(),
                    "Bearer blocked-405" => (
                        StatusCode::METHOD_NOT_ALLOWED,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        r#"{"error":{"code":"3012","message":"unusual activity"}}"#,
                    )
                        .into_response(),
                    _ => (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_ok\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"pool-ok\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    )
                        .into_response(),
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("vault.key"), vec![9u8; 32]).unwrap();
        let settings = json!({
            "providers": [{ "id": "zai", "kind": "zai", "enabled": true }],
            "zai": {
                "accounts": [
                    { "id": "z_json", "token": "json-dry", "enabled": true },
                    { "id": "z_405", "token": "blocked-405", "enabled": true },
                    { "id": "z_ok", "token": "ok", "enabled": true },
                    { "id": "z_zero", "token": "zero", "enabled": true, "quotas": { "GLM-5.4": { "remaining": 0, "total": 100 } } }
                ]
            }
        });
        crate::storage::save_settings(dir.path(), settings.clone()).unwrap();

        let svc = ZaiService::new(format!("http://{addr}"), PoolConfig::default());
        crate::gateway::account_store::sync_into_pool(&settings, "zai", &svc.pool);
        // Zero-quota account must be skipped by scheduled() even before any HTTP call.
        assert!(
            svc.pool
                .scheduled(
                    "zai",
                    &settings,
                    "GLM-5.4",
                    None,
                    &["z_json".into(), "z_405".into(), "z_ok".into()],
                    10_000,
                )
                .is_none()
        );
        let sent = svc
            .send_messages_stream_via_exit(
                &crate::gateway::compatible_exit::Exit::Direct {},
                None,
                "GLM-5.4",
                &json!({ "messages": [{ "role": "user", "content": "hi" }] }),
                &settings,
                std::time::Duration::from_secs(5),
                10_000,
                Some(dir.path()),
            )
            .await
            .unwrap();
        let crate::gateway::native_upstream::Sent::Stream(body, _) = sent else {
            panic!("expected stream from z_ok");
        };
        let out = String::from_utf8_lossy(
            &axum::body::to_bytes(body, 64 * 1024).await.unwrap(),
        )
        .into_owned();
        assert!(out.contains("pool-ok"), "got: {out}");

        let saved = crate::storage::load_settings(dir.path()).unwrap();
        let accts = saved["zai"]["accounts"].as_array().unwrap();
        let z_json = accts.iter().find(|a| a["id"] == "z_json").unwrap();
        let z_405 = accts.iter().find(|a| a["id"] == "z_405").unwrap();
        assert!(z_json["exhausted"]["GLM-5.4"].as_u64().unwrap() > 10_000);
        assert_eq!(z_405["modelCaps"]["GLM-5.4"]["code"], "3012");
    }
}
