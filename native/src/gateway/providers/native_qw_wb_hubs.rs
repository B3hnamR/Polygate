//! Shared login hubs, URL/JWT helpers, and balance HTTP fetchers for QwenWork and WorkBuddy.
#![allow(dead_code)]
use super::account_store;
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use super::native_oauth;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;
use uuid::Uuid;

pub(super) const QWEN_BASE: &str = "https://gateway.qwenwork.ai";
pub(super) const QWEN_CLIENT_ID: &str = "cc65e5fc-05bd-4f5d-a4e8-0df19aa3d75a";
pub(super) const WB_INTL: &str = "https://www.codebuddy.ai";
pub(super) const WB_CN: &str = "https://www.workbuddy.cn";
pub(super) const WB_LEGACY: &str = "https://www.workbuddy.ai";
pub(super) const WB_CN_AUTH: &str = "https://copilot.tencent.com";
pub(super) const MAX_PENDING_LOGINS: usize = 20;

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

pub(super) fn err_json(status: StatusCode, msg: &str) -> Response {
    super::direct::json_response(status, json!({ "error": msg }))
}

pub(super) fn provider_base_override(settings: &Value, kind: &str) -> Option<String> {
    settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("kind").and_then(Value::as_str) == Some(kind))
        })
        .and_then(|p| p.get("baseUrl"))
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| {
            !s.is_empty()
                && s != QWEN_BASE
                && s != WB_INTL
                && s != WB_CN
                && s != WB_LEGACY
                && s != WB_CN_AUTH
        })
}

pub(super) fn wb_origin(site: &str, override_base: Option<&str>) -> String {
    if let Some(b) = override_base {
        return b.to_owned();
    }
    match site {
        "cn" => WB_CN.to_owned(),
        "workbuddy" => WB_LEGACY.to_owned(),
        _ => WB_INTL.to_owned(),
    }
}

pub(super) fn wb_auth_origin(site: &str, override_base: Option<&str>) -> String {
    if let Some(b) = override_base {
        return b.to_owned();
    }
    if site == "cn" {
        WB_CN_AUTH.to_owned()
    } else {
        wb_origin(site, None)
    }
}

pub(super) fn is_allowed_wb_auth_url(raw: &str, override_base: Option<&str>) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    let Some(host) = u.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    if let Some(b) = override_base
        && let Ok(bu) = Url::parse(b)
        && bu.host_str().map(str::to_ascii_lowercase).as_deref() == Some(host.as_str())
    {
        return matches!(u.scheme(), "http" | "https");
    }
    if u.scheme() != "https" {
        return false;
    }
    matches!(
        host.as_str(),
        "codebuddy.cn" | "codebuddy.ai" | "workbuddy.ai" | "workbuddy.cn" | "tencent.com"
    ) || host.ends_with(".codebuddy.cn")
        || host.ends_with(".codebuddy.ai")
        || host.ends_with(".workbuddy.ai")
        || host.ends_with(".workbuddy.cn")
        || host.ends_with(".tencent.com")
}

pub(super) fn valid_uid(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 200
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:@+-".contains(&b))
}

pub(super) fn decode_jwt_payload(token: &str) -> Option<Value> {
    let seg = token.split('.').nth(1)?;
    let mut out = Vec::with_capacity((seg.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in seg.bytes() {
        let v = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    serde_json::from_slice(&out).ok()
}

pub(super) fn parse_expiry_ms(val: Option<&Value>, ttl_ms: u64) -> u64 {
    if let Some(n) = val.and_then(Value::as_f64)
        && n.is_finite()
        && n > 0.0
    {
        return if n < 1e12 {
            (n * 1000.0) as u64
        } else {
            n as u64
        };
    }
    if let Some(s) = val.and_then(Value::as_str)
        && let Some(ms) = super::native_zai_client::parse_rfc3339_ms(s)
    {
        return ms;
    }
    now_ms().saturating_add(ttl_ms)
}

/// Parses WorkBuddy `expiresIn` where numbers `< 1e9` represent relative seconds from now.
pub(super) fn parse_relative_expiry_ms(val: Option<&Value>, ttl_ms: u64) -> u64 {
    if let Some(n) = val.and_then(Value::as_f64)
        && n.is_finite()
        && n > 0.0
        && n < 1e9
    {
        return now_ms().saturating_add((n * 1000.0) as u64);
    }
    parse_expiry_ms(val, ttl_ms)
}

/// Formats a UTC epoch ms timestamp shifted to UTC+8 as `"YYYY-MM-DD HH:MM:SS"`.
fn format_beijing_wall_clock(ms: u64) -> String {
    let total_secs = (ms.saturating_add(28_800_000)) / 1000;
    let days = (total_secs / 86_400) as i64;
    let sod = total_secs % 86_400;
    let h = sod / 3_600;
    let m = (sod % 3_600) / 60;
    let s = sod % 60;
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    if mo <= 2 {
        y += 1;
    }
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}")
}

#[derive(Clone)]
pub(super) struct QwenPending {
    pub(super) nonce: String,
    pub(super) verifier: String,
    pub(super) expires: u64,
    pub(super) expected: Option<String>,
    pub(super) route_id: Option<String>,
    pub(super) busy: bool,
}

#[derive(Clone, Default)]
pub struct QwenLoginHub {
    sessions: Arc<Mutex<HashMap<String, QwenPending>>>,
}

impl QwenLoginHub {
    pub(super) fn expire(&self, now: u64) {
        if let Ok(mut m) = self.sessions.lock() {
            m.retain(|_, s| s.expires > now);
        }
    }

    pub fn cancel(&self, state: &str) {
        if let Ok(mut m) = self.sessions.lock() {
            m.remove(state);
        }
    }

    pub fn start(
        &self,
        expected: Option<String>,
        route_id: Option<String>,
        timeout_ms: u64,
        base_override: Option<&str>,
    ) -> Result<Value, (StatusCode, &'static str)> {
        let now = now_ms();
        self.expire(now);
        let pkce = native_oauth::generate_pkce()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "PKCE generation failed"))?;
        let nonce = Uuid::new_v4().to_string();
        let state = Uuid::new_v4().to_string();
        let machine_id = Uuid::new_v4().to_string();
        let base = base_override.unwrap_or(QWEN_BASE);
        let mut cb = Url::parse(&format!("{base}/device/selectAccounts"))
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Bad QwenWork URL"))?;
        cb.query_pairs_mut()
            .append_pair("client_id", QWEN_CLIENT_ID)
            .append_pair("redirect_uri", "qwenwork://")
            .append_pair("challenge", &pkce.challenge)
            .append_pair("challenge_method", "S256")
            .append_pair("nonce", &nonce)
            .append_pair("machine_id", &machine_id);
        let mut sign_in = Url::parse(&format!("{base}/users/sign-in"))
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Bad QwenWork URL"))?;
        sign_in
            .query_pairs_mut()
            .append_pair("biz_variant", "qoderwork")
            .append_pair("oauth_callback", cb.as_str());
        let mut guard = self
            .sessions
            .lock()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Login state poisoned"))?;
        if guard.len() >= MAX_PENDING_LOGINS {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "Too many pending QwenWork logins.",
            ));
        }
        guard.insert(
            state.clone(),
            QwenPending {
                nonce,
                verifier: pkce.verifier,
                expires: now.saturating_add(timeout_ms),
                expected,
                route_id,
                busy: false,
            },
        );
        Ok(json!({ "state": state, "timeout": timeout_ms, "url": sign_in.to_string() }))
    }

    pub(super) fn take_busy(
        &self,
        state: &str,
    ) -> Result<Option<QwenPending>, (StatusCode, &'static str)> {
        let now = now_ms();
        let mut m = self
            .sessions
            .lock()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Login state poisoned"))?;
        let Some(s) = m.get_mut(state) else {
            return Err((StatusCode::BAD_REQUEST, "Login expired. Start again."));
        };
        if s.expires <= now {
            m.remove(state);
            return Err((StatusCode::BAD_REQUEST, "Login expired. Start again."));
        }
        if s.busy {
            return Ok(None);
        }
        s.busy = true;
        Ok(Some(s.clone()))
    }

    pub(super) fn clear_busy(&self, state: &str) {
        if let Ok(mut m) = self.sessions.lock()
            && let Some(s) = m.get_mut(state)
        {
            s.busy = false;
        }
    }
}

#[derive(Clone)]
pub(super) struct WorkBuddyPending {
    pub(super) remote_state: String,
    pub(super) site: String,
    pub(super) route_id: Option<String>,
    pub(super) expires: u64,
    pub(super) busy: bool,
    pub(super) token: Option<Value>,
}

#[derive(Clone, Default)]
pub struct WorkBuddyLoginHub {
    pub(super) sessions: Arc<Mutex<HashMap<String, WorkBuddyPending>>>,
}

impl WorkBuddyLoginHub {
    pub(super) fn expire(&self, now: u64) {
        if let Ok(mut m) = self.sessions.lock() {
            m.retain(|_, s| s.expires > now);
        }
    }

    pub fn cancel(&self, state: &str) {
        if let Ok(mut m) = self.sessions.lock() {
            m.remove(state);
        }
    }

    pub(super) fn take_busy(
        &self,
        state: &str,
    ) -> Result<Option<WorkBuddyPending>, (StatusCode, &'static str)> {
        let now = now_ms();
        let mut m = self
            .sessions
            .lock()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Login state poisoned"))?;
        let Some(s) = m.get_mut(state) else {
            return Err((StatusCode::BAD_REQUEST, "Sign-in expired. Start again."));
        };
        if s.expires <= now {
            m.remove(state);
            return Err((StatusCode::BAD_REQUEST, "Sign-in expired. Start again."));
        }
        if s.busy {
            return Ok(None);
        }
        s.busy = true;
        Ok(Some(s.clone()))
    }

    pub(super) fn finish_busy(&self, state: &str, token: Option<Value>, remove: bool) {
        if let Ok(mut m) = self.sessions.lock() {
            if remove {
                m.remove(state);
            } else if let Some(s) = m.get_mut(state) {
                s.busy = false;
                if token.is_some() {
                    s.token = token;
                }
            }
        }
    }
}

pub(super) fn save_and_sync(
    state: &StandaloneState,
    provider: &str,
    settings: Value,
) -> Result<(), Response> {
    let pool = if provider == "qwenwork" {
        &state.providers.qwenwork.pool
    } else {
        &state.providers.workbuddy.pool
    };
    let snap = settings.clone();
    crate::storage::save_settings(&state.backend.state_dir, settings)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "save_failed"))?;
    account_store::sync_into_pool(&snap, provider, pool);
    Ok(())
}

pub(super) fn resolve_provider_exit(
    state: &StandaloneState,
    settings: &Value,
    kind: &str,
    override_route: Option<&str>,
) -> Result<Exit, String> {
    let route_id = override_route.or_else(|| {
        settings
            .get(kind)
            .and_then(|p| p.get("routeId"))
            .and_then(Value::as_str)
    });
    native_exit_resolver::resolve_manual_exit(settings, route_id, &state.proxies, now_ms()).map(|(_, e)| e)
}

pub(super) fn upsert_account_preserving(
    settings: &mut Value,
    provider: &str,
    uid: &str,
    acct: Value,
) {
    const PRESERVE_KEYS: &[&str] = &[
        "group",
        "remark",
        "paused",
        "disabled",
        "credits",
        "total",
        "history",
        "plan",
        "balance",
        "balanceChecked",
        "checked",
        "exceeded",
        "refresh",
        "deviceToken",
        "models",
    ];
    if let Some(root) = settings.as_object_mut() {
        let sec = root.entry(provider).or_insert_with(|| json!({}));
        if let Some(sec_obj) = sec.as_object_mut() {
            let arr = sec_obj.entry("accounts").or_insert_with(|| json!([]));
            if let Some(list) = arr.as_array_mut() {
                if let Some(existing) = list.iter_mut().find(|a| {
                    a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str) == Some(uid)
                }) {
                    if let (Some(dst), Some(src)) = (existing.as_object_mut(), acct.as_object()) {
                        for (k, v) in src {
                            if PRESERVE_KEYS.contains(&k.as_str())
                                && let Some(prev) = dst.get(k)
                            {
                                let is_empty_fresh = v.is_null()
                                    || v.as_str() == Some("")
                                    || v.as_array().is_some_and(Vec::is_empty);
                                let has_meaningful_prev = !prev.is_null()
                                    && prev.as_str() != Some("")
                                    && prev.as_array().is_none_or(|a| !a.is_empty());
                                if (k == "paused" || k == "disabled" || k == "exceeded")
                                    && prev.is_boolean()
                                {
                                    continue;
                                }
                                if is_empty_fresh && has_meaningful_prev {
                                    continue;
                                }
                            }
                            dst.insert(k.clone(), v.clone());
                        }
                    } else {
                        *existing = acct;
                    }
                } else {
                    list.push(acct);
                }
            }
        }
    }
}

pub(super) fn upsert_account(settings: &mut Value, provider: &str, uid: &str, acct: Value) {
    upsert_account_preserving(settings, provider, uid, acct);
}

pub(super) fn apply_credit_update(acct: &mut Map<String, Value>, credits: f64, total: Option<f64>) {
    let prev = acct.get("credits").and_then(Value::as_f64);
    if let Some(before) = prev
        && (credits - before).abs() > f64::EPSILON
    {
        let hist = acct.entry("history").or_insert_with(|| json!([]));
        if let Some(arr) = hist.as_array_mut() {
            arr.insert(
                0,
                json!({
                    "time": now_ms(),
                    "before": before,
                    "after": credits,
                    "delta": credits - before,
                }),
            );
            arr.truncate(100);
        }
    }
    acct.insert("credits".into(), json!(credits));
    if let Some(t) = total {
        acct.insert("total".into(), json!(t));
    }
    acct.insert("exceeded".into(), json!(credits <= 0.0));
    acct.insert("checked".into(), json!(now_ms()));
}

pub(super) fn with_qwen_client_headers(
    mut req: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    for (k, v) in super::qwenwork_service::CLIENT_HEADERS {
        req = req.header(*k, *v);
    }
    req
}

pub(super) async fn refresh_qwen_token(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    refresh_token: &str,
) -> Result<(String, String, u64), String> {
    let url = format!("{base}/api/v1/deviceToken/refresh");
    let req = with_qwen_client_headers(
        native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)?
            .header("accept", "application/json")
            .header("x-request-id", Uuid::new_v4().to_string())
            .header("x-qwenwork-client-id", QWEN_CLIENT_ID),
    )
    .json(&json!({
        "client_id": QWEN_CLIENT_ID,
        "redirect_uri": "qwenwork://",
        "refresh_token": refresh_token,
    }));
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Cannot reach QwenWork refresh: {e}"))?;
    let status = resp.status();
    let doc: Value = resp
        .json()
        .await
        .map_err(|_| format!("QwenWork refresh invalid JSON (HTTP {})", status.as_u16()))?;
    if !status.is_success() {
        return Err(format!("QwenWork refresh HTTP {}", status.as_u16()));
    }
    let d = doc.get("data").unwrap_or(&doc);
    let tok = d
        .get("device_token")
        .or_else(|| d.get("token"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    if tok.is_empty() {
        return Err("QwenWork refresh returned no token.".to_owned());
    }
    let next_refresh = d
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(refresh_token)
        .to_owned();
    let claims = decode_jwt_payload(&tok).unwrap_or(json!({}));
    let exp = parse_expiry_ms(
        d.get("expires_at").or_else(|| claims.get("exp")),
        604_800_000,
    );
    Ok((tok, next_refresh, exp))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn refresh_wb_token(
    client: &reqwest::Client,
    exit: &Exit,
    origin: &str,
    site: &str,
    uid: &str,
    token: &str,
    refresh_token: &str,
    device_token: Option<&str>,
) -> Result<(String, String, u64), String> {
    let url = format!("{}/v2/plugin/auth/token/refresh", origin.trim_end_matches('/'));
    let req = super::native_wb_headers::apply_refresh_headers(
        native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)?,
        site,
        uid,
        token,
        refresh_token,
        device_token,
    )
    .json(&json!({}));
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Cannot reach WorkBuddy refresh: {e}"))?;
    let status = resp.status();
    let doc: Value = resp
        .json()
        .await
        .map_err(|_| format!("WorkBuddy refresh invalid JSON (HTTP {})", status.as_u16()))?;
    if !status.is_success() || doc.get("code").and_then(Value::as_i64).is_some_and(|c| c != 0) {
        return Err(format!("WorkBuddy refresh HTTP {}", status.as_u16()));
    }
    let d = doc.get("data").unwrap_or(&doc);
    let next_tok = d
        .get("accessToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    if next_tok.is_empty() {
        return Err("WorkBuddy refresh returned no access token.".to_owned());
    }
    let next_refresh = d
        .get("refreshToken")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(refresh_token)
        .to_owned();
    let exp = parse_relative_expiry_ms(d.get("expiresIn"), 86_400_000);
    Ok((next_tok, next_refresh, exp))
}

pub(super) async fn fetch_qwen_balance(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    token: &str,
) -> Result<Value, String> {
    let url = format!("{base}/api/v1/adapter/user/account-context?include=user,plan,quota");
    let req = with_qwen_client_headers(
        native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?
            .header("accept", "application/json")
            .header("x-request-id", Uuid::new_v4().to_string())
            .header("x-qwenwork-client-id", QWEN_CLIENT_ID),
    )
    .header("user-agent", "qoderwork/2.1.0")
    .bearer_auth(token);
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Cannot reach QwenWork: {e}"))?;
    let status = resp.status();
    let doc: Value = resp
        .json()
        .await
        .map_err(|_| format!("QwenWork returned invalid JSON (HTTP {})", status.as_u16()))?;
    if !status.is_success() {
        return Err(format!("QwenWork balance HTTP {}", status.as_u16()));
    }
    Ok(doc.get("data").cloned().unwrap_or(doc))
}

pub(super) async fn fetch_qwen_user_balance(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    token: &str,
) -> Result<Value, String> {
    let url = format!("{base}/api/v1/adapter/user/balance");
    let req = with_qwen_client_headers(
        native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?
            .header("accept", "application/json")
            .header("x-request-id", Uuid::new_v4().to_string())
            .header("x-qwenwork-client-id", QWEN_CLIENT_ID),
    )
    .header("user-agent", "qoderwork/2.1.0")
    .bearer_auth(token);
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Cannot reach QwenWork: {e}"))?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return fetch_qwen_balance(client, exit, base, token).await;
    }
    let doc: Value = resp
        .json()
        .await
        .map_err(|_| format!("QwenWork returned invalid JSON (HTTP {})", status.as_u16()))?;
    if !status.is_success() {
        return Err(format!("QwenWork balance HTTP {}", status.as_u16()));
    }
    Ok(doc.get("data").cloned().unwrap_or(doc))
}

/// Extracts nested `data.quota` and `data.plan` fields from QwenWork `account-context` or `/balance`.
pub(super) fn apply_qwen_context_update(acct: &mut Map<String, Value>, data: &Value) -> Value {
    use super::native_deepai_app::parse_json_f64;
    const PLAN_KEYS: &[&str] = &[
        "name",
        "pid",
        "type",
        "status",
        "expires_at",
        "start_at",
        "end_at",
        "renew_at",
        "billing_cycle",
        "auto_renew",
        "tier",
    ];
    let quota = data.get("quota").filter(|v| v.is_object()).unwrap_or(data);
    // An invalid explicit figure is not permission to use a different balance
    // or to record exhaustion. Keep the last successful snapshot intact.
    let reported = ["remaining", "available"].into_iter()
        .filter_map(|key| quota.get(key))
        .find(|value| !value.is_null());
    if reported.is_some() && parse_json_f64(reported).is_none() {
        return json!({});
    }
    let mut fields_map = Map::new();
    for src in [data, quota] {
        if let Value::Object(m) = numeric_fields(src) {
            for (k, v) in m {
                fields_map.insert(k, v);
            }
        }
    }
    let fields = Value::Object(fields_map);
    acct.insert("balance".into(), fields.clone());
    acct.insert("balanceChecked".into(), json!(now_ms()));
    if let Some(plan_obj) = data.get("plan").and_then(Value::as_object) {
        let mut sub = Map::new();
        for k in PLAN_KEYS {
            if let Some(v) = plan_obj.get(*k)
                && (v.is_string() || v.is_boolean() || v.is_number())
            {
                sub.insert((*k).to_owned(), v.clone());
            }
        }
        if !sub.is_empty() {
            acct.insert("subscription".into(), Value::Object(sub));
        }
    }
    if let Some(plan) = data.get("plan").and_then(|p| {
        p.as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                p.get("name")
                    .or_else(|| p.get("tier"))
                    .or_else(|| p.get("code"))
                    .and_then(Value::as_str)
            })
    }) {
        acct.insert("plan".into(), json!(plan));
    }
    let rem = parse_json_f64(quota.get("remaining"))
        .or_else(|| parse_json_f64(quota.get("available")))
        .or_else(|| parse_json_f64(quota.get("credits")))
        .or_else(|| parse_json_f64(data.get("credits")))
        .or_else(|| parse_json_f64(data.get("remaining")))
        .or_else(|| parse_json_f64(data.get("available")))
        .or_else(|| (quota["exceeded"] == true).then_some(0.0));
    let total = parse_json_f64(quota.get("total")).or_else(|| parse_json_f64(data.get("total")));
    if let Some(c) = rem {
        apply_credit_update(acct, c, total);
    }
    if quota.get("exceeded").and_then(Value::as_bool) == Some(true) {
        acct.insert("exceeded".into(), json!(true));
    }
    fields
}

pub(super) async fn fetch_wb_balance(
    client: &reqwest::Client,
    exit: &Exit,
    origin: &str,
    site: &str,
    uid: &str,
    token: &str,
    device_token: Option<&str>,
) -> Result<(f64, Option<f64>), String> {
    let url = if site == "cn" {
        format!("{origin}/v2/billing/meter/get-user-resource")
    } else {
        format!("{origin}/billing/meter/get-user-resource-summary")
    };
    let body = if site == "cn" {
        let now = now_ms();
        let end = now.saturating_add(101 * 365 * 86_400_000);
        json!({
            "PageNumber": 1,
            "PageSize": 100,
            "ProductCode": "p_tcaca",
            "Status": [0, 3],
            "PackageEndTimeRangeBegin": format_beijing_wall_clock(now),
            "PackageEndTimeRangeEnd": format_beijing_wall_clock(end),
        })
    } else {
        json!({})
    };
    let req = super::native_wb_headers::apply_billing_headers(
        native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)?,
        site,
        uid,
        token,
        site != "cn",
        device_token,
    )
    .json(&body);
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Cannot reach WorkBuddy: {e}"))?;
    let status = resp.status();
    let doc: Value = resp
        .json()
        .await
        .map_err(|_| format!("WorkBuddy returned invalid JSON (HTTP {})", status.as_u16()))?;
    if !status.is_success() || doc.get("code").and_then(Value::as_i64).is_some_and(|c| c != 0) {
        let msg = doc
            .get("msg")
            .or_else(|| doc.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("");
        return Err(if msg.is_empty() {
            format!("WorkBuddy balance HTTP {}", status.as_u16())
        } else {
            msg.to_owned()
        });
    }
    let data = doc.get("data").unwrap_or(&doc);
    let rem = data
        .get("CycleRemainCapacity")
        .or_else(|| data.get("remaining"))
        .or_else(|| data.get("credits"))
        .or_else(|| data.get("Remain"))
        .and_then(Value::as_f64);
    let total = data
        .get("CycleTotalCapacity")
        .or_else(|| data.get("total"))
        .or_else(|| data.get("Total"))
        .and_then(Value::as_f64);
    if let Some(r) = rem {
        return Ok((r, total));
    }
    if let Some(pkgs) = data
        .get("Packages")
        .or_else(|| {
            data.get("Response")
                .and_then(|r| r.get("Data"))
                .and_then(|d| d.get("Packages"))
        })
        .or_else(|| {
            data.get("Response")
                .and_then(|r| r.get("Data"))
                .and_then(|d| d.get("Accounts"))
        })
        .and_then(Value::as_array)
    {
        use super::native_deepai_app::parse_json_f64;
        let is_cn = site == "cn";
        let mut r_sum = 0.0;
        let mut t_sum = 0.0;
        let mut any = false;
        for p in pkgs {
            if is_cn {
                let cycle_size = parse_json_f64(p.get("CycleCapacitySize"));
                let cycle_rem = parse_json_f64(p.get("CycleCapacityRemain"));
                let use_base = !cycle_size.is_some_and(|c| c > 0.0);
                let limit = if use_base {
                    parse_json_f64(p.get("CapacitySize"))
                } else {
                    cycle_size
                };
                let left = if use_base {
                    parse_json_f64(p.get("CapacityRemain"))
                } else {
                    cycle_rem
                };
                if let (Some(l), Some(r)) = (limit, left) {
                    t_sum += l;
                    r_sum += r;
                    any = true;
                }
            } else {
                let rv = parse_json_f64(p.get("CycleRemainCapacity"))
                    .or_else(|| parse_json_f64(p.get("Remain")))
                    .or_else(|| parse_json_f64(p.get("remaining")));
                let tv = parse_json_f64(p.get("CycleTotalCapacity"))
                    .or_else(|| parse_json_f64(p.get("Total")))
                    .or_else(|| parse_json_f64(p.get("total")));
                if let Some(v) = rv {
                    r_sum += v;
                    any = true;
                }
                if let Some(v) = tv {
                    t_sum += v;
                }
            }
        }
        if any {
            return Ok((r_sum, (t_sum > 0.0).then_some(t_sum)));
        }
    }
    Err("No balance reported by WorkBuddy.".to_owned())
}

pub(super) fn numeric_fields(obj: &Value) -> Value {
    const ALLOWED: &[&str] = &["balance", "available", "remaining", "credits", "total", "used"];
    let mut out = Map::new();
    if let Some(map) = obj.as_object() {
        for (k, v) in map {
            if ALLOWED.contains(&k.as_str()) && v.is_number() {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}
