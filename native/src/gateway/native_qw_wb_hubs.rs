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
    native_exit_resolver::resolve_exit(settings, route_id, &state.proxies, now_ms()).map(|(_, e)| e)
}

pub(super) fn upsert_account(settings: &mut Value, provider: &str, uid: &str, acct: Value) {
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

pub(super) async fn fetch_qwen_balance(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    token: &str,
) -> Result<Value, String> {
    let url = format!("{base}/api/v1/adapter/user/account-context?include=user,plan,quota");
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?
        .header("accept", "application/json")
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

pub(super) async fn fetch_wb_balance(
    client: &reqwest::Client,
    exit: &Exit,
    origin: &str,
    site: &str,
    token: &str,
) -> Result<(f64, Option<f64>), String> {
    let domain = Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    let url = if site == "cn" {
        format!("{origin}/v2/billing/meter/get-user-resource")
    } else {
        format!("{origin}/billing/meter/get-user-resource-summary")
    };
    let body = if site == "cn" {
        json!({ "PageNumber": 1, "PageSize": 100, "ProductCode": "p_tcaca", "Status": [0, 3] })
    } else {
        json!({})
    };
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)?
        .header("content-type", "application/json")
        .header("x-domain", domain)
        .bearer_auth(token)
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
        let mut r_sum = 0.0;
        let mut t_sum = 0.0;
        let mut any = false;
        for p in pkgs {
            let rv = p
                .get("CycleCapacityRemain")
                .or_else(|| p.get("CapacityRemain"))
                .or_else(|| p.get("CycleRemainCapacity"))
                .or_else(|| p.get("Remain"))
                .or_else(|| p.get("remaining"))
                .and_then(Value::as_f64);
            if let Some(v) = rv {
                r_sum += v;
                any = true;
            }
            let tv = p
                .get("CycleCapacitySize")
                .or_else(|| p.get("CapacitySize"))
                .or_else(|| p.get("CycleTotalCapacity"))
                .or_else(|| p.get("Total"))
                .or_else(|| p.get("total"))
                .and_then(Value::as_f64);
            if let Some(v) = tv {
                t_sum += v;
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
