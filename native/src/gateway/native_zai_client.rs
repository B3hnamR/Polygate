//! Shared Z.ai protocol, identity, OAuth CLI exchange, balance, and ZCode desktop credential
//! helpers ported directly from `backend/providers/zai/{pool,claims,auth,generator}.ts`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use super::pool_coordinator::PoolCoordinator;
use regex::Regex;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::digest::{SHA256, digest};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const ZAI_BASE: &str = "https://zcode.z.ai/api/v1";
pub const ZAI_APP_VERSION: &str = "4.2.0";
pub const CLI_CLIENT_ID: &str = "client_P8X5CMWmlaRO9gyO-KSqtg";
pub const CHAT_AUTHORIZE_URL: &str = "https://chat.z.ai/api/oauth/authorize";
pub const CHAT_REFRESH_URL: &str = "https://chat.z.ai/api/v1/auths/refresh";
pub const MAX_ZAI_ACCOUNTS: usize = 2000;
pub const MASK: &str = "••••••••";

static JWT_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"([^\s:]+@[^\s:]+):([^:\s]*):(?:([^:\s]+):)?(eyJ[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+)",
    )
    .expect("valid regex")
});
static CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"code=(code-[0-9a-fA-F]+)").expect("valid regex"));
static STATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[?&]state=([^&]+)").expect("valid regex"));

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Zero-dependency RFC3339 / ISO-8601 UTC timestamp parser returning epoch milliseconds.
pub fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..10].parse().ok()?;
    let hh: i64 = s[11..13].parse().ok()?;
    let mm: i64 = s[14..16].parse().ok()?;
    let ss: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let rest = &s[19..];
    let mut frac_ms: i64 = 0;
    let tz_part = if let Some(after_dot) = rest.strip_prefix('.') {
        let len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let digits = &after_dot[..len];
        let mut scale = 100i64;
        for b in digits.bytes().take(3) {
            frac_ms += i64::from(b - b'0') * scale;
            scale /= 10;
        }
        &after_dot[len..]
    } else {
        rest
    };
    let tz_sec: i64 = if tz_part.is_empty() || tz_part == "Z" || tz_part == "z" {
        0
    } else if tz_part.len() >= 6 && (tz_part.starts_with('+') || tz_part.starts_with('-')) {
        let sign = if tz_part.starts_with('-') { -1i64 } else { 1i64 };
        let th: i64 = tz_part[1..3].parse().ok()?;
        let tm: i64 = tz_part[4..6].parse().ok()?;
        sign * (th * 3600 + tm * 60)
    } else {
        return None;
    };
    // Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
    let y_adj = y - i64::from(m <= 2);
    let era = y_adj.div_euclid(400);
    let yoe = (y_adj - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let secs = days * 86_400 + hh * 3_600 + mm * 60 + ss - tz_sec;
    let ms = secs.saturating_mul(1000).saturating_add(frac_ms);
    (ms >= 0).then_some(ms as u64)
}

/// Decodes standard or URL-safe base64 (with or without padding).
pub fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let mut clean = Vec::with_capacity(input.len());
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        clean.push(v);
    }
    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk.len() >= 3 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() >= 4 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(out)
}

/// Decodes the JSON payload of a JWT without verifying the signature.
pub fn decode_jwt_claims(token: &str) -> Map<String, Value> {
    let trimmed = token.trim();
    let clean = trimmed
        .strip_prefix("workos:")
        .or_else(|| trimmed.strip_prefix("WORKOS:"))
        .unwrap_or(trimmed);
    let mut parts = clean.split('.');
    let _hdr = parts.next();
    let Some(payload) = parts.next() else {
        return Map::new();
    };
    let Some(bytes) = b64_decode(payload) else {
        return Map::new();
    };
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

pub fn redact_jwt_lines(text: &str, all: bool) -> String {
    if all {
        JWT_LINE_RE
            .replace_all(text, "$1:[redacted]:[redacted]")
            .into_owned()
    } else {
        JWT_LINE_RE
            .replace(text, "$1:[redacted]:[redacted]")
            .into_owned()
    }
}

pub fn zai_base_url(settings: &Value) -> String {
    let raw = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
        })
        .and_then(|p| p.get("baseUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(ZAI_BASE)
        .trim()
        .trim_end_matches('/');
    if raw.eq_ignore_ascii_case("https://chat.z.ai") {
        ZAI_BASE.to_owned()
    } else {
        raw.to_owned()
    }
}

fn semver_older(a: &str, b: &str) -> bool {
    let pa: Vec<u32> = a.split('.').filter_map(|p| p.parse().ok()).collect();
    let pb: Vec<u32> = b.split('.').filter_map(|p| p.parse().ok()).collect();
    if pa.len() != 3 || pb.len() != 3 {
        return false;
    }
    pa < pb
}

pub fn zai_client_version(settings: &Value) -> String {
    let saved = settings
        .get("zai")
        .and_then(|z| z.get("clientVersion"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if saved.is_empty() || semver_older(saved, ZAI_APP_VERSION) {
        ZAI_APP_VERSION.to_owned()
    } else {
        saved.to_owned()
    }
}

pub fn claim_platform() -> String {
    let os = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    format!("{os}-{arch}")
}

/// Exact port of `backend/providers/zai/pool.ts:clientHeaders`.
pub fn zai_client_headers(
    token: &str,
    device_mid: &str,
    include_api_key: bool,
    ver: &str,
) -> reqwest::header::HeaderMap {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    let clean = token
        .trim()
        .strip_prefix("Bearer ")
        .or_else(|| token.trim().strip_prefix("bearer "))
        .unwrap_or(token.trim())
        .trim();
    let os_cat = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let ua = format!("ZCode/{ver} ai-sdk/provider-utils/4.0.27 runtime/node.js/24");
    let mut h = HeaderMap::new();
    let pairs: [(&str, String); 17] = [
        ("accept", "*/*".into()),
        ("accept-language", "*".into()),
        ("content-type", "application/json".into()),
        ("http-referer", "https://zcode.z.ai".into()),
        ("sec-fetch-mode", "cors".into()),
        ("anthropic-version", "2023-06-01".into()),
        ("anthropic-beta", "mid-conversation-system-2026-04-07".into()),
        ("authorization", format!("Bearer {clean}")),
        ("user-agent", ua),
        ("x-client-language", "en-US".into()),
        ("x-client-timezone", "UTC".into()),
        ("x-os-category", os_cat.into()),
        ("x-platform", claim_platform()),
        ("x-release-channel", "production".into()),
        ("x-title", "Z Code@electron".into()),
        ("x-zcode-agent", "glm".into()),
        ("x-device-mid", device_mid.to_owned()),
    ];
    for (k, v) in pairs {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            h.insert(name, val);
        }
    }
    if include_api_key && let Ok(val) = HeaderValue::from_str(clean) {
        h.insert(HeaderName::from_static("x-api-key"), val);
    }
    h
}

pub fn is_start_plan_id(plan_id: &str, include_campaign: bool) -> bool {
    let id = plan_id.trim();
    id.starts_with("zcode-v3-start-plan-")
        && (include_campaign
            || !matches!(id, "zcode-v3-start-plan-1024" | "zcode-v3-start-plan-500m"))
}

pub fn qualifies_start(raw: &Value, now: u64) -> bool {
    let now_s = now as f64 / 1000.0;
    let Some(plans) = raw.get("plans").and_then(Value::as_array) else {
        return false;
    };
    let balances = raw
        .get("balances")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for plan in plans {
        let status = plan.get("status").and_then(Value::as_str).unwrap_or("");
        let plan_id = plan.get("plan_id").and_then(Value::as_str).unwrap_or("");
        let starts_at = plan.get("starts_at").and_then(Value::as_f64).unwrap_or(0.0);
        let ends_at = plan.get("ends_at").and_then(Value::as_f64).unwrap_or(0.0);
        if status != "active"
            || !is_start_plan_id(plan_id, false)
            || starts_at > now_s
            || (ends_at > 0.0 && ends_at <= now_s)
        {
            continue;
        }
        let upid = plan.get("user_plan_id").and_then(Value::as_str);
        let matching: Vec<&Value> = balances
            .iter()
            .filter(|b| upid.is_some() && b.get("user_plan_id").and_then(Value::as_str) == upid)
            .collect();
        if matching.is_empty() {
            return true;
        }
        if matching.iter().any(|b| {
            b.get("available_units")
                .or_else(|| b.get("remaining_units"))
                .or_else(|| b.get("remaining"))
                .or_else(|| b.get("left"))
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                })
                .unwrap_or(0.0)
                > 0.0
        }) {
            return true;
        }
    }
    false
}

pub fn weekend_window(now: u64, utc_offset_hours: f64) -> Value {
    const DAY_MS: i64 = 86_400_000;
    const WEEKEND_START_DAY: i64 = 6;
    const WEEKEND_LENGTH_MS: i64 = 2 * DAY_MS;
    let offset_ms = (utc_offset_hours * 3_600_000.0) as i64;
    let shifted_ms = now as i64 + offset_ms;
    let day_index = shifted_ms.div_euclid(DAY_MS);
    let utc_day = (day_index + 4).rem_euclid(7);
    let days_since_sat = (utc_day - WEEKEND_START_DAY + 7).rem_euclid(7);
    let start_local_ms = (day_index - days_since_sat) * DAY_MS;
    let end_local_ms = start_local_ms + WEEKEND_LENGTH_MS;
    let active = shifted_ms >= start_local_ms && shifted_ms < end_local_ms;
    let next_local_ms = if start_local_ms > shifted_ms {
        start_local_ms
    } else {
        start_local_ms + 7 * DAY_MS
    };
    json!({
        "active": active,
        "startsAt": start_local_ms - offset_ms,
        "endsAt": end_local_ms - offset_ms,
        "nextStartsAt": next_local_ms - offset_ms,
        "utcOffsetHours": utc_offset_hours,
    })
}

/// Fetches `GET /zcode-plan/billing/balance?app_version=...` using full ZCode headers.
pub async fn fetch_balance(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    ver: &str,
    token: &str,
    device_mid: &str,
) -> Result<Value, String> {
    let url = format!(
        "{base}/zcode-plan/billing/balance?app_version={}",
        super::native_relay_deploy::pct_encode(ver)
    );
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?;
    let resp = req
        .headers(zai_client_headers(token, device_mid, true, ver))
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if status >= 400 || body.get("code").and_then(Value::as_i64) != Some(0) {
        return Err(body
            .get("msg")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Balance HTTP {status}")));
    }
    Ok(body.get("data").cloned().unwrap_or(json!({})))
}

/// Exact port of `backend/providers/zai/claims.ts:exchangeChatForZcodeJwt`.
/// Exchanges a `chat.z.ai` web JWT (with optional `__Secure-owui_refresh` rotation)
/// for a ZCode coding JWT. Returns `(zcode_token, updated_chat_token, updated_refresh_cookie)`.
#[allow(clippy::too_many_arguments)]
pub async fn exchange_chat_for_zcode_jwt(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    ver: &str,
    email: &str,
    chat_token: &str,
    refresh_cookie: Option<&str>,
    device_mid: &str,
) -> Result<(String, String, Option<String>), String> {
    let mut poll_token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let init_url = format!("{base}/oauth/cli/init");
    let init_resp = native_exit_resolver::request_for_exit(
        client,
        exit,
        reqwest::Method::POST,
        &init_url,
    )?
    .headers(zai_client_headers(&poll_token, device_mid, false, ver))
    .timeout(Duration::from_secs(25))
    .json(&json!({ "provider": "zai" }))
    .send()
    .await
    .map_err(|e| e.to_string())?;
    let init_status = init_resp.status().as_u16();
    let init_json: Value = init_resp.json().await.unwrap_or(json!({}));
    let data = init_json.get("data").cloned().unwrap_or(json!({}));
    let flow_id = data
        .get("flow_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if init_status >= 400 || init_json.get("code").and_then(Value::as_i64) != Some(0) || flow_id.is_empty() {
        return Err(init_json
            .get("msg")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("OAuth CLI init failed (HTTP {init_status})")));
    }
    if let Some(pt) = data.get("poll_token").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        poll_token = pt.to_owned();
    }
    let auth_url = data.get("authorize_url").and_then(Value::as_str).unwrap_or("");
    let state = STATE_RE
        .captures(auth_url)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
        .unwrap_or_default();
    let parsed_auth = url::Url::parse(auth_url).ok();
    let q_get = |k: &str| {
        parsed_auth
            .as_ref()
            .and_then(|u| u.query_pairs().find(|(qk, _)| qk == k).map(|(_, v)| v.into_owned()))
    };
    let redirect_uri = q_get("redirect_uri").unwrap_or_else(|| {
        format!(
            "{}/app/oauth/login?redirect={}&app_version={}",
            base.trim_end_matches("/api/v1"),
            super::native_relay_deploy::pct_encode("zcode://oauth/callback"),
            super::native_relay_deploy::pct_encode(ver)
        )
    });
    let client_id = q_get("client_id").unwrap_or_else(|| CLI_CLIENT_ID.to_owned());
    let response_type = q_get("response_type").unwrap_or_else(|| "code".to_owned());
    let interval_ms = data
        .get("poll_interval_sec")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v != 0.0)
        .unwrap_or(2.0)
        .trunc()
        .clamp(1.0, 30.0) as u64
        * 1000;

    let mut cur_chat = chat_token.to_owned();
    let mut cur_cookie = refresh_cookie.map(str::to_owned);
    let form_body = format!(
        "client_id={}&redirect_uri={}&state={}&response_type={}&action=approve",
        super::native_relay_deploy::pct_encode(&client_id),
        super::native_relay_deploy::pct_encode(&redirect_uri),
        super::native_relay_deploy::pct_encode(&state),
        super::native_relay_deploy::pct_encode(&response_type),
    );
    let do_auth = |web_tok: &str| {
        let fb = form_body.clone();
        let wt = web_tok.to_owned();
        async move {
            let req = native_exit_resolver::request_for_exit(
                client,
                exit,
                reqwest::Method::POST,
                CHAT_AUTHORIZE_URL,
            )?;
            let resp = req
                .header("authorization", format!("Bearer {wt}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-region", "overseas")
                .header("origin", "https://chat.z.ai")
                .header("x-webui-csrf", "1")
                .header("user-agent", "Mozilla/5.0")
                .body(fb)
                .timeout(Duration::from_secs(25))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let st = resp.status().as_u16();
            let v: Value = resp.json().await.unwrap_or(json!({}));
            Ok::<(u16, Value), String>((st, v))
        }
    };
    let (mut auth_st, mut auth_json) = do_auth(&cur_chat).await?;
    let mut code = auth_json
        .get("redirect_url")
        .and_then(Value::as_str)
        .and_then(|u| CODE_RE.captures(u))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned());
    if code.is_none()
        && let Some(ref grant) = cur_cookie
        && let Ok(req) = native_exit_resolver::request_for_exit(
            client,
            exit,
            reqwest::Method::POST,
            CHAT_REFRESH_URL,
        )
        && let Ok(resp) = req
            .header("authorization", format!("Bearer {cur_chat}"))
            .header("cookie", format!("__Secure-owui_refresh={grant}"))
            .header("x-webui-csrf", "1")
            .header("content-type", "application/json")
            .header("origin", "https://chat.z.ai")
            .header("user-agent", "Mozilla/5.0")
            .body("{}")
            .timeout(Duration::from_secs(30))
            .send()
            .await
    {
        let new_cookie = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|s| {
                s.strip_prefix("__Secure-owui_refresh=")
                    .and_then(|rest| rest.split(';').next())
                    .map(str::to_owned)
            });
        let ok = resp.status().is_success();
        let fresh: Value = resp.json().await.unwrap_or(json!({}));
        if ok
            && let Some(new_tok) = fresh
                .get("data")
                .and_then(|d| d.get("token"))
                .and_then(Value::as_str)
                .filter(|t| t.split('.').count() == 3)
        {
            let claims = decode_jwt_claims(new_tok);
            let claim_email = claims
                .get("email")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase);
            if claim_email.is_none() || claim_email.as_deref() == Some(&email.to_ascii_lowercase())
            {
                cur_chat = new_tok.to_owned();
                if let Some(nc) = new_cookie {
                    cur_cookie = Some(nc);
                }
                let retry = do_auth(&cur_chat).await?;
                auth_st = retry.0;
                auth_json = retry.1;
                code = auth_json
                    .get("redirect_url")
                    .and_then(Value::as_str)
                    .and_then(|u| CODE_RE.captures(u))
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_owned());
            }
        }
    }
    let Some(code_str) = code.filter(|_| auth_st < 400) else {
        return Err(auth_json
            .get("msg")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("OAuth consent failed (HTTP {auth_st})")));
    };
    let cb_url = format!(
        "{base}/oauth/cli/callback/zai?code={}&state={}",
        super::native_relay_deploy::pct_encode(&code_str),
        super::native_relay_deploy::pct_encode(&state)
    );
    let _ = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &cb_url)?
        .headers(zai_client_headers(&poll_token, device_mid, false, ver))
        .timeout(Duration::from_secs(25))
        .send()
        .await;
    for i in 0..15 {
        let poll_url = format!(
            "{base}/oauth/cli/poll/{}",
            super::native_relay_deploy::pct_encode(&flow_id)
        );
        let resp = native_exit_resolver::request_for_exit(
            client,
            exit,
            reqwest::Method::GET,
            &poll_url,
        )?
        .headers(zai_client_headers(&poll_token, device_mid, false, ver))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| e.to_string())?;
        let body: Value = resp.json().await.unwrap_or(json!({}));
        let d = body.get("data").unwrap_or(&Value::Null);
        match d.get("status").and_then(Value::as_str) {
            Some("ready") => {
                if let Some(tok) = d
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Ok((tok.to_owned(), cur_chat, cur_cookie));
                }
            }
            Some(s @ ("expired" | "denied" | "cancelled")) => {
                return Err(format!("OAuth CLI flow {s}"));
            }
            _ => {}
        }
        if i < 14 {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
        }
    }
    Err("OAuth CLI poll timed out waiting for ZCode token".to_owned())
}

/// Resolves the ZCode desktop home directory matching `backend/providers/zai/paths.ts`.
pub fn zcode_home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("ZCODE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(h);
    }
    if let Some(b) = std::env::var_os("ZCODE_DATA_BASE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(b).join(".zcode");
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".zcode")
}

/// Decrypts ZCode desktop `enc:v1:<iv>.<tag>.<ct>` AES-256-GCM credentials.
pub fn decrypt_zcode_secret(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("enc:v1:") else {
        return (!trimmed.is_empty()).then_some(trimmed.to_owned());
    };
    let mut parts = rest.split('.');
    let iv = b64_decode(parts.next()?)?;
    let tag = b64_decode(parts.next()?)?;
    let ct = b64_decode(parts.next()?)?;
    if iv.len() != 12 || tag.len() != 16 {
        return None;
    }
    let secret = if let Ok(s) = std::env::var("ZCODE_CREDENTIAL_SECRET")
        && !s.is_empty()
    {
        s
    } else {
        let plat = if cfg!(windows) {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_default();
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_default();
        format!("zcode-credential-fallback:{plat}:{home}:{user}")
    };
    let key_bytes = digest(&SHA256, secret.as_bytes());
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key_bytes.as_ref()).ok()?);
    let nonce = Nonce::try_assume_unique_for_key(&iv).ok()?;
    let mut in_out = Vec::with_capacity(ct.len() + tag.len());
    in_out.extend_from_slice(&ct);
    in_out.extend_from_slice(&tag);
    let plain = key.open_in_place(nonce, Aad::empty(), &mut in_out).ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

pub fn read_zcode_device_mid() -> Option<String> {
    let home = zcode_home_dir();
    for p in [
        home.join("v2").join("telemetry-state.json"),
        home.join("telemetry-state.json"),
    ] {
        let Ok(raw) = std::fs::read_to_string(p) else {
            continue;
        };
        let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let Ok(doc) = serde_json::from_str::<Value>(clean) else {
            continue;
        };
        if let Some(mid) = doc
            .get("deviceMid")
            .or_else(|| doc.get("device_mid"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(mid.to_owned());
        }
    }
    None
}

/// Reads ZCode desktop accounts from `~/.zcode/v2/credentials.json` (decrypting `enc:v1:`).
pub fn read_zcode_desktop_accounts(custom_path: Option<&Path>) -> Result<Vec<Map<String, Value>>, String> {
    let path = custom_path
        .map(PathBuf::from)
        .unwrap_or_else(|| zcode_home_dir().join("v2").join("credentials.json"));
    if !path.is_file() {
        return Err("ZCode desktop credentials were not found on this machine. Open ZCode and sign in, or use Login with ZCode.".to_owned());
    }
    let raw = std::fs::read_to_string(&path).map_err(|_| "Could not read ZCode credentials file".to_owned())?;
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let doc: Value = serde_json::from_str(clean).map_err(|_| "Invalid JSON in ZCode credentials file".to_owned())?;
    let default_mid = read_zcode_device_mid().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut out = Vec::new();
    let push_token = |out: &mut Vec<Map<String, Value>>, tok_raw: &str, email_hint: Option<&str>, refresh_raw: Option<&str>, mid: &str| {
        let Some(tok) = decrypt_zcode_secret(tok_raw) else {
            return;
        };
        if tok.split('.').count() != 3 {
            return;
        }
        let claims = decode_jwt_claims(&tok);
        let id = claims
            .get("user_id")
            .or_else(|| claims.get("sub"))
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .filter(|s| !s.is_empty())
            .or_else(|| email_hint.map(str::to_ascii_lowercase))
            .unwrap_or_default();
        if id.is_empty() {
            return;
        }
        let mut obj = Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("token".into(), json!(tok));
        obj.insert("enabled".into(), json!(true));
        obj.insert("deviceMid".into(), json!(mid));
        obj.insert("source".into(), json!("app"));
        if let Some(em) = email_hint
            .or_else(|| claims.get("email").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
        {
            obj.insert("email".into(), json!(em.to_ascii_lowercase()));
        }
        if let Some(exp) = claims.get("exp").and_then(Value::as_u64) {
            obj.insert("expiresAt".into(), json!(exp.saturating_mul(1000)));
        }
        if let Some(rf) = refresh_raw.and_then(decrypt_zcode_secret) {
            obj.insert("refreshToken".into(), json!(rf));
        }
        if let Some(cid) = claims.get("client_id").and_then(Value::as_str) {
            obj.insert("clientId".into(), json!(cid));
        }
        if let Some(iss) = claims.get("iss").and_then(Value::as_str) {
            obj.insert("issuer".into(), json!(iss));
        }
        out.push(obj);
    };
    if let Some(obj) = doc.as_object() {
        let user_info = obj
            .get("oauth:zai:user_info")
            .and_then(|v| {
                if let Some(s) = v.as_str() {
                    let dec = decrypt_zcode_secret(s)?;
                    serde_json::from_str::<Value>(&dec).ok()
                } else {
                    Some(v.clone())
                }
            })
            .or_else(|| obj.get("user").cloned());
        let email_hint = user_info
            .as_ref()
            .and_then(|u| u.get("email"))
            .and_then(Value::as_str);
        let refresh = obj
            .get("refreshToken")
            .or_else(|| obj.get("refresh_token"))
            .or_else(|| obj.get("oauth:zai:refresh_token"))
            .and_then(Value::as_str);
        for key in ["zcodejwttoken", "zcodeJWT", "access_token", "token"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                push_token(&mut out, v, email_hint, refresh, &default_mid);
            }
        }
        for (k, v) in obj {
            if k.starts_with("account-provider:coding-plan:account:")
                && k.ends_with(":api-key")
                && let Some(s) = v.as_str()
            {
                push_token(&mut out, s, email_hint, refresh, &default_mid);
            }
        }
    }
    let list = doc
        .as_array()
        .cloned()
        .or_else(|| doc.get("accounts").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    for entry in list {
        if let Some(tok) = entry
            .get("access_token")
            .or_else(|| entry.get("token"))
            .and_then(Value::as_str)
        {
            let em = entry.get("email").and_then(Value::as_str);
            let rf = entry
                .get("refreshToken")
                .or_else(|| entry.get("refresh_token"))
                .and_then(Value::as_str);
            let mid = entry
                .get("deviceMid")
                .or_else(|| entry.get("device_mid"))
                .and_then(Value::as_str)
                .unwrap_or(&default_mid);
            push_token(&mut out, tok, em, rf, mid);
        }
    }
    // Deduplicate by id, keeping newest iat.
    let mut dedup: std::collections::BTreeMap<String, Map<String, Value>> =
        std::collections::BTreeMap::new();
    for acct in out {
        let id = acct.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        if id.is_empty() {
            continue;
        }
        let iat = acct
            .get("token")
            .and_then(Value::as_str)
            .and_then(|t| decode_jwt_claims(t).get("iat").and_then(Value::as_u64))
            .unwrap_or(0);
        let prev_iat = dedup
            .get(&id)
            .and_then(|a| a.get("token"))
            .and_then(Value::as_str)
            .and_then(|t| decode_jwt_claims(t).get("iat").and_then(Value::as_u64))
            .unwrap_or(0);
        if !dedup.contains_key(&id) || iat >= prev_iat {
            dedup.insert(id, acct);
        }
    }
    Ok(dedup.into_values().collect())
}

/// Persists a generated account after optional OAuth exchange + balance check,
/// saves vault BEFORE syncing pool, and appends email to `registered.json`.
#[allow(clippy::too_many_arguments)]
pub fn adopt_generated_account(
    state_dir: &Path,
    gen_dir: &Path,
    email: &str,
    zcode_token: &str,
    chat_token: &str,
    password: &str,
    refresh_cookie: Option<&str>,
    device_mid: &str,
    raw_balance: Option<&Value>,
    hinted: bool,
    pool: Option<&PoolCoordinator>,
) -> Result<(String, bool), String> {
    let mut settings = crate::storage::load_settings(state_dir)
        .ok_or_else(|| "no_settings".to_owned())?;
    let claims = decode_jwt_claims(zcode_token);
    let id = claims
        .get("user_id")
        .or_else(|| claims.get("sub"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| email.to_ascii_lowercase());
    let existed = settings
        .get("zai")
        .and_then(|z| z.get("accounts"))
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|a| a.get("id").and_then(Value::as_str) == Some(&id)));
    if !existed {
        let count = settings
            .get("zai")
            .and_then(|z| z.get("accounts"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if count >= MAX_ZAI_ACCOUNTS {
            return Err(format!("Keep at most {MAX_ZAI_ACCOUNTS} Z.ai accounts. Purge drained accounts first."));
        }
    }
    let now = now_ms();
    let mut acct = Map::new();
    acct.insert("id".into(), json!(id));
    acct.insert("email".into(), json!(email.to_ascii_lowercase()));
    acct.insert("name".into(), json!(email.to_ascii_lowercase()));
    acct.insert("token".into(), json!(zcode_token));
    acct.insert("chatToken".into(), json!(chat_token));
    acct.insert("deviceMid".into(), json!(device_mid));
    acct.insert("enabled".into(), json!(true));
    acct.insert("source".into(), json!("generator"));
    if !password.is_empty() {
        acct.insert("password".into(), json!(password));
    }
    if let Some(rc) = refresh_cookie.filter(|s| !s.is_empty()) {
        acct.insert("refreshCookie".into(), json!(rc));
    }
    if let Some(exp) = claims.get("exp").and_then(Value::as_u64) {
        acct.insert("expiresAt".into(), json!(exp.saturating_mul(1000)));
    }
    if let Some(cid) = claims.get("client_id").and_then(Value::as_str) {
        acct.insert("clientId".into(), json!(cid));
    }
    if let Some(iss) = claims.get("iss").and_then(Value::as_str) {
        acct.insert("issuer".into(), json!(iss));
    }
    if let Some(raw) = raw_balance {
        let (plans, quotas) = super::native_zai_balance::parse_balance(raw, now);
        if !plans.is_empty() || raw.get("plans").is_some() {
            acct.insert("plans".into(), Value::Array(plans));
        }
        if !quotas.is_empty() {
            acct.insert("quotas".into(), Value::Object(quotas));
        }
        if let Some(balances) = raw.get("balances").and_then(Value::as_array) {
            acct.insert("balances".into(), Value::Array(balances.clone()));
        }
        acct.insert("hasPlan".into(), json!(hinted || qualifies_start(raw, now)));
        acct.insert("checkedAt".into(), json!(now));
        acct.insert("planCheckedAt".into(), json!(now));
    } else if hinted {
        acct.insert("hasPlan".into(), json!(true));
        acct.insert("planCheckedAt".into(), json!(now));
    }
    if !existed {
        acct.insert("addedAt".into(), json!(now));
    }
    super::account_store::upsert_account(&mut settings, "zai", &acct)
        .map_err(|e| e.to_owned())?;
    if let Some(z) = settings.get_mut("zai").and_then(Value::as_object_mut)
        && z.get("active").and_then(Value::as_str).is_none_or(str::is_empty)
    {
        z.insert("active".into(), json!(id));
    }
    let snap = settings.clone();
    crate::storage::save_settings(state_dir, settings).map_err(|e| e.to_string())?;
    if let Some(p) = pool {
        super::account_store::sync_into_pool(&snap, "zai", p);
    }
    // Append email to registered.json (matches generator.ts:551-553).
    let reg_path = gen_dir.join("registered.json");
    let mut emails: std::collections::BTreeSet<String> = std::fs::read_to_string(&reg_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("emails").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|v| v.as_str().map(str::to_ascii_lowercase))
                .collect()
        })
        .unwrap_or_default();
    emails.insert(email.to_ascii_lowercase());
    let _ = std::fs::write(
        reg_path,
        serde_json::to_string(&json!({ "emails": emails })).unwrap_or_default(),
    );
    Ok((id, existed))
}
