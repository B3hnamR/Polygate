//! Native Z.ai Anthropic Messages streaming adapter for `zai_service.rs`.
//! Reuses `crate::providers::zai::build_request` and `crate::providers::messages::MessagesStream`
//! with exact ZCode headers, start-event inspection, error classification, and live SSE streaming.
use super::pool_coordinator::AccountLease;
use crate::providers::messages::MessagesStream;
use axum::body::{Body, Bytes};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MESSAGES_PATH: &str = "/zcode-plan/anthropic/v1/messages";
pub const OVERLOAD_ATTEMPTS: usize = 11;
pub const OVERLOAD_BASE_MS: u64 = 2_000;
pub const OVERLOAD_MAX_MS: u64 = 60_000;
const DEFAULT_MAX_OUTPUT: u64 = 128_000;
const GLM54_MAX_OUTPUT: u64 = 131_072;
const MAX_FIRST_EVENT_BYTES: usize = 1024 * 1024;

pub fn overload_backoff_ms(attempt: usize, retry_after_ms: u64) -> u64 {
    if retry_after_ms > 0 {
        return retry_after_ms.min(OVERLOAD_MAX_MS);
    }
    let exp = 1u64.checked_shl(attempt.min(8) as u32).unwrap_or(256);
    OVERLOAD_BASE_MS.saturating_mul(exp).min(OVERLOAD_MAX_MS)
}

fn client_language() -> String {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim().split('.').next().unwrap_or("").replace('_', "-");
            if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                return trimmed;
            }
        }
    }
    "en-US".to_owned()
}

fn client_timezone() -> String {
    std::env::var("TZ")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "UTC".to_owned())
}

pub fn os_release() -> &'static str {
    static OS_VER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OS_VER
        .get_or_init(|| {
            #[cfg(windows)]
            {
                use winreg::{RegKey, enums::HKEY_LOCAL_MACHINE};
                if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE)
                    .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
                {
                    let major: Result<u32, _> = key.get_value("CurrentMajorVersionNumber");
                    let minor: Result<u32, _> = key.get_value("CurrentMinorVersionNumber");
                    let build: Result<String, _> = key.get_value("CurrentBuildNumber");
                    if let (Ok(maj), Ok(min), Ok(bld)) = (major, minor, build)
                        && !bld.trim().is_empty()
                    {
                        return format!("{maj}.{min}.{}", bld.trim());
                    }
                }
                "10.0.22631".to_owned()
            }
            #[cfg(target_os = "linux")]
            {
                std::fs::read_to_string("/proc/sys/kernel/osrelease")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "6.0.0".to_owned())
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                "24.0.0".to_owned()
            }
        })
        .as_str()
}

pub fn wire_model_id(model: &str) -> &str {
    if model.eq_ignore_ascii_case("glm-5.4") {
        "glm-5.4"
    } else {
        model
    }
}

pub fn model_output_cap(model: &str) -> u64 {
    if model.eq_ignore_ascii_case("glm-5.4") {
        GLM54_MAX_OUTPUT
    } else {
        DEFAULT_MAX_OUTPUT
    }
}

pub fn zai_setting<'a>(settings: &'a Value, key: &str) -> Option<&'a Value> {
    settings
        .get("zai")
        .and_then(|z| z.get(key).or_else(|| z.get("settings").and_then(|s| s.get(key))))
}

pub fn resolve_base_url(service_base: &str, settings: &Value) -> String {
    let trimmed = service_base.trim().trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(super::native_zai_client::ZAI_BASE)
        || trimmed.eq_ignore_ascii_case("https://chat.z.ai")
    {
        super::native_zai_client::zai_base_url(settings)
    } else {
        trimmed.to_owned()
    }
}

pub fn zai_pacing_gap_ms(settings: &Value, pool_mode: &str) -> u64 {
    if pool_mode == "single" {
        return 0;
    }
    if let Some(pacing) = zai_setting(settings, "pacing").and_then(Value::as_object) {
        if pacing.get("enabled").and_then(Value::as_bool) == Some(false) {
            return 0;
        }
        let min_ms = pacing
            .get("minGapMs")
            .and_then(Value::as_u64)
            .unwrap_or(150);
        let max_ms = pacing
            .get("maxGapMs")
            .and_then(Value::as_u64)
            .unwrap_or(400)
            .max(min_ms);
        if max_ms == 0 {
            return 0;
        }
        let span = max_ms.saturating_sub(min_ms);
        if span == 0 {
            return min_ms;
        }
        let rnd = uuid::Uuid::new_v4().as_u128() as u64;
        return min_ms.saturating_add(rnd % (span + 1));
    }
    zai_setting(settings, "pacingMs")
        .or_else(|| zai_setting(settings, "minRequestGapMs"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

pub fn build_zai_headers(
    token: &str,
    ver: &str,
    session_id: &str,
    anthropic_beta: Option<&str>,
) -> HeaderMap {
    let mut h = HeaderMap::new();
    let clean = token
        .trim()
        .strip_prefix("Bearer ")
        .or_else(|| token.trim().strip_prefix("bearer "))
        .unwrap_or(token.trim());
    let ua = format!("ZCode/{ver} ai-sdk/provider-utils/4.0.27 runtime/node.js/24");
    let os_cat = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let platform = super::native_zai_client::claim_platform();
    let mut beta_parts = vec!["mid-conversation-system-2026-04-07"];
    if let Some(extra) = anthropic_beta {
        for part in extra.split(',') {
            let p = part.trim();
            if !p.is_empty() && !beta_parts.contains(&p) {
                beta_parts.push(p);
            }
        }
    }
    let pairs = [
        ("accept", "*/*".to_owned()),
        ("accept-language", "*".to_owned()),
        ("content-type", "application/json".to_owned()),
        ("http-referer", "https://zcode.z.ai".to_owned()),
        ("sec-fetch-mode", "cors".to_owned()),
        ("anthropic-version", "2023-06-01".to_owned()),
        ("anthropic-beta", beta_parts.join(",")),
        ("authorization", format!("Bearer {clean}")),
        ("x-api-key", clean.to_owned()),
        ("user-agent", ua),
        ("x-client-language", client_language()),
        ("x-client-timezone", client_timezone()),
        ("x-os-category", os_cat.to_owned()),
        ("x-os-version", os_release().to_owned()),
        ("x-platform", platform),
        ("x-release-channel", "production".to_owned()),
        ("x-title", "Z Code@electron".to_owned()),
        ("x-zcode-agent", "glm".to_owned()),
        ("x-zcode-query-source", "main_turn".to_owned()),
        ("x-zcode-app-version", ver.to_owned()),
        ("x-zcode-session-type", "main".to_owned()),
        ("x-query-id", uuid::Uuid::new_v4().to_string()),
        ("x-request-id", uuid::Uuid::new_v4().to_string()),
        ("x-zcode-trace-id", uuid::Uuid::new_v4().to_string()),
        ("x-session-id", session_id.to_owned()),
    ];
    for (k, v) in pairs {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            h.insert(name, val);
        }
    }
    h
}

pub fn build_zai_body(
    chat: &Value,
    model: &str,
    settings: &Value,
    device_mid: &str,
    session_id: &str,
) -> Result<Value, String> {
    let wire = wire_model_id(model);
    let harness = zai_setting(settings, "bootstrapHarness")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let policy = if model.eq_ignore_ascii_case("glm-5.4") {
        zai_setting(settings, "glm54Reasoning")
            .cloned()
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    let input = json!({
        "cap": model_output_cap(model),
        "harness": harness,
        "policy": policy,
        "native": false,
        "source": chat,
    });
    let mut out = crate::providers::zai::build_request(wire, &input)?;
    let has_user_id = out
        .get("metadata")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key("user_id"));
    if !has_user_id {
        let user_id = json!({
            "device_id": device_mid,
            "account_uuid": "",
            "session_id": session_id,
        })
        .to_string();
        if !out.get("metadata").is_some_and(Value::is_object) {
            out["metadata"] = json!({});
        }
        out["metadata"]["user_id"] = json!(user_id);
    }
    Ok(out)
}

pub fn parse_error(status: u16, text: &str) -> (String, String) {
    if let Ok(d) = serde_json::from_str::<Value>(text) {
        let e = d.get("error").unwrap_or(&d);
        if e.is_object() {
            let code = e
                .get("code")
                .or_else(|| e.get("statusCode"))
                .or_else(|| e.get("type"))
                .map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))
                .unwrap_or_else(|| format!("http_{status}"));
            let msg = e
                .get("message")
                .or_else(|| e.get("msg"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| text.chars().take(400).collect());
            return (code, msg);
        }
    }
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if status == 405
        && (trimmed.to_ascii_lowercase().starts_with("<!doctype")
            || trimmed.to_ascii_lowercase().starts_with("<html"))
    {
        return (
            "http_405".to_owned(),
            "ZCode upstream returned HTTP 405 with an HTML error page.".to_owned(),
        );
    }
    (format!("http_{status}"), text.chars().take(400).collect())
}

pub fn is_quota(status: u16, code: &str, text: &str) -> bool {
    status == 402
        || code == "11113"
        || code == "1005"
        || text.to_ascii_lowercase().contains("insufficient balance")
}

pub fn is_block(status: u16, code: &str, msg: &str) -> bool {
    status == 405 || code.contains("3012") || msg.to_ascii_lowercase().contains("unusual activity")
}

pub fn is_overload(code: &str) -> bool {
    code == "1305" || code == "overloaded_error"
}

pub fn is_client_not_supported(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("official zcode client") || lower.contains("client is not supported")
}

pub fn is_suspended_account(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("start plan has been disabled for misuse")
        || lower.contains("account has been suspended for misusing the start plan")
}

pub fn is_entitlement(code: &str) -> bool {
    let upper = code.to_ascii_uppercase();
    upper.contains("ENTITLEMENT") || upper.contains("SUBSCRIB") || upper.contains("PLAN")
}

pub fn looks_like_edge_block(body: &str, _status: u16) -> bool {
    if body.is_empty() {
        return false;
    }
    let head: String = body.chars().take(4096).collect::<String>().to_ascii_lowercase();
    if !head.contains("<!doctype") && !head.contains("<html") {
        return false;
    }
    const EDGE_MARKERS: &[&str] = &[
        "does not have permission to get url",
        "your client does not have permission",
        "access denied",
        "attention required! | cloudflare",
        "cf-error-details",
        "request blocked by",
    ];
    EDGE_MARKERS.iter().any(|m| head.contains(m))
}

pub fn retry_after_ms(headers: &HeaderMap) -> u64 {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0)
    {
        return ms.ceil() as u64;
    }
    if let Some(secs) = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0)
    {
        return (secs * 1000.0).ceil() as u64;
    }
    0
}

fn find_sse_boundary(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\n' && bytes[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < bytes.len()
            && bytes[i] == b'\r'
            && bytes[i + 1] == b'\n'
            && bytes[i + 2] == b'\r'
            && bytes[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
}

fn sse_data(block: &str) -> String {
    let mut parts = Vec::new();
    for line in block.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            parts.push(rest.trim_start_matches(' '));
        }
    }
    parts.join("\n")
}

pub(super) fn map_inline_error_status(code: &str, msg: &str) -> u16 {
    if is_block(0, code, msg) {
        403
    } else if is_quota(0, code, msg) {
        402
    } else if is_overload(code) {
        529
    } else if code == "authentication_error" {
        401
    } else if code == "permission_error" || is_entitlement(code) {
        403
    } else if code == "rate_limit_error" {
        429
    } else if matches!(code, "invalid_request_error" | "validation_error") {
        400
    } else {
        502
    }
}

pub type StreamReject = Box<(u16, String, AccountLease)>;

/// Inspects the first meaningful Anthropic Messages SSE event and either rejects
/// with `(mapped_status, error_json, lease)` or returns a live OpenAI chat SSE `Body`.
pub async fn inspect_and_stream(
    response: reqwest::Response,
    client_model: String,
    lease: AccountLease,
    now_ms: u64,
) -> Result<Body, StreamReject> {
    let mut stream = response.bytes_stream();
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(now_ms / 1000, |d| d.as_secs());
    let mut converter = MessagesStream::new(client_model, created, true);
    let mut buf = String::new();
    let mut initial_out = Vec::<u8>::new();
    let mut started = false;

    while !started {
        let next = stream.next().await;
        let eof = match next {
            Some(Ok(chunk)) => {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                if buf.len() > MAX_FIRST_EVENT_BYTES {
                    return Err(Box::new((
                        502,
                        json!({ "error": { "message": "Z.ai returned no message_start event." } })
                            .to_string(),
                        lease,
                    )));
                }
                false
            }
            Some(Err(e)) => {
                return Err(Box::new((502, format!("Z.ai stream error: {}", e.without_url()), lease)));
            }
            None => true,
        };
        while let Some((idx, sep)) = find_sse_boundary(&buf).or_else(|| {
            (eof && !buf.trim().is_empty()).then_some((buf.len(), 0))
        }) {
            let block = buf[..idx].to_owned();
            buf = buf[idx + sep..].to_owned();
            let data = sse_data(&block);
            if data.trim().is_empty() {
                continue;
            }
            let Ok(event) = serde_json::from_str::<Value>(&data) else {
                return Err(Box::new((
                    502,
                    json!({ "error": { "message": "Z.ai returned an invalid first stream event." } })
                        .to_string(),
                    lease,
                )));
            };
            let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");
            if ev_type == "ping" {
                continue;
            }
            if ev_type == "error" || (ev_type.is_empty() && event.get("error").is_some()) {
                let (code, msg) = parse_error(200, &data);
                let st = map_inline_error_status(&code, &msg);
                return Err(Box::new((st, data, lease)));
            }
            if ev_type != "message_start" {
                return Err(Box::new((
                    502,
                    json!({ "error": { "message": "Z.ai did not begin with a message_start event." } })
                        .to_string(),
                    lease,
                )));
            }
            if let Ok(Some(chunk)) = converter.feed(event) {
                initial_out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
            }
            started = true;
            break;
        }
        if !started && eof {
            return Err(Box::new((
                502,
                json!({ "error": { "message": "Z.ai returned no message_start event." } })
                    .to_string(),
                lease,
            )));
        }
    }

    struct RelayState<S> {
        stream: S,
        converter: MessagesStream,
        buf: String,
        pending: Vec<u8>,
        lease: Option<AccountLease>,
        now_ms: u64,
        done: bool,
    }
    impl<S> Drop for RelayState<S> {
        fn drop(&mut self) {
            if let Some(l) = self.lease.take() {
                l.finish_ok(self.now_ms);
            }
        }
    }
    let state = RelayState {
        stream,
        converter,
        buf,
        pending: initial_out,
        lease: Some(lease),
        now_ms,
        done: false,
    };
    let out_stream = futures_util::stream::unfold(state, |mut st| async move {
        if !st.pending.is_empty() {
            let bytes = Bytes::from(std::mem::take(&mut st.pending));
            return Some((Ok::<_, std::io::Error>(bytes), st));
        }
        if st.done {
            return None;
        }
        loop {
            while let Some((idx, sep)) = find_sse_boundary(&st.buf) {
                let block = st.buf[..idx].to_owned();
                st.buf = st.buf[idx + sep..].to_owned();
                let data = sse_data(&block);
                if data.trim().is_empty() {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");
                if ev_type == "ping" {
                    continue;
                }
                let is_stop = ev_type == "message_stop";
                match st.converter.feed(event) {
                    Ok(Some(chunk)) => {
                        st.pending
                            .extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
                    }
                    Ok(None) => {}
                    Err(err_obj) => {
                        st.done = true;
                        if let Some(l) = st.lease.take() {
                            l.finish_fail(502, false, 0, st.now_ms);
                        }
                        return Some((
                            Ok(Bytes::from(format!("data: {err_obj}\n\n"))),
                            st,
                        ));
                    }
                }
                if is_stop {
                    st.done = true;
                    st.pending.extend_from_slice(b"data: [DONE]\n\n");
                    if let Some(l) = st.lease.take() {
                        l.finish_ok(st.now_ms);
                    }
                }
                if !st.pending.is_empty() {
                    return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                }
            }
            match st.stream.next().await {
                Some(Ok(chunk)) => st.buf.push_str(&String::from_utf8_lossy(&chunk)),
                Some(Err(e)) => {
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        l.finish_fail(502, false, 0, st.now_ms);
                    }
                    let err = json!({ "error": { "message": e.without_url().to_string() } });
                    return Some((Ok(Bytes::from(format!("data: {err}\n\n"))), st));
                }
                None => {
                    if !st.buf.trim().is_empty() {
                        let tail = std::mem::take(&mut st.buf);
                        let data = sse_data(&tail);
                        if !data.trim().is_empty()
                            && let Ok(event) = serde_json::from_str::<Value>(&data)
                            && event.get("type").and_then(Value::as_str) != Some("ping")
                        {
                            match st.converter.feed(event) {
                                Ok(Some(chunk)) => {
                                    st.pending
                                        .extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
                                }
                                Ok(None) => {}
                                Err(err_obj) => {
                                    st.done = true;
                                    if let Some(l) = st.lease.take() {
                                        l.finish_fail(502, false, 0, st.now_ms);
                                    }
                                    return Some((
                                        Ok(Bytes::from(format!("data: {err_obj}\n\n"))),
                                        st,
                                    ));
                                }
                            }
                        }
                    }
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        l.finish_ok(st.now_ms);
                    }
                    st.pending.extend_from_slice(b"data: [DONE]\n\n");
                    return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                }
            }
        }
    });
    Ok(Body::from_stream(out_stream))
}

#[allow(clippy::too_many_arguments)]
pub fn persist_account_outcome(
    state_dir: &std::path::Path,
    acct_id: &str,
    model: &str,
    status: u16,
    code: &str,
    msg: &str,
    cooldown_ms: u64,
    blocked_cooldown_ms: u64,
    retry_ms: u64,
    now_ms: u64,
) {
    let _ = crate::storage::update_settings(state_dir, |s| {
        let Some(obj) = s
            .get_mut("zai")
            .and_then(|z| z.get_mut("accounts"))
            .and_then(Value::as_array_mut)
            .and_then(|arr| {
                arr.iter_mut()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(acct_id))
            })
            .and_then(Value::as_object_mut)
        else {
            return Ok::<_, ()>(());
        };
        let prev_errs = obj.get("errorCount").and_then(Value::as_u64).unwrap_or(0);
        obj.insert("errorCount".into(), json!(prev_errs.saturating_add(1)));
        let short_msg: String = msg.chars().take(200).collect();
        let entry = json!({
            "ts": now_ms,
            "status": status,
            "code": code,
            "message": short_msg,
            "model": model,
        });
        let hist = obj.entry("errorHistory").or_insert_with(|| json!([]));
        if let Some(arr) = hist.as_array_mut() {
            arr.push(entry);
            if arr.len() > 50 {
                let drop_n = arr.len() - 50;
                arr.drain(0..drop_n);
            }
        }
        let cap_msg: String = msg.chars().take(240).collect();
        let set_cap = |obj: &mut serde_json::Map<String, Value>, dur_ms: u64, cap_code: &str| {
            let release_at = now_ms.saturating_add(dur_ms.max(1_000));
            let caps = obj.entry("modelCaps").or_insert_with(|| json!({}));
            if let Some(m) = caps.as_object_mut() {
                m.insert(
                    model.to_owned(),
                    json!({ "code": cap_code, "message": cap_msg, "releaseAt": release_at }),
                );
            }
            release_at
        };
        if status == 401 {
            let strikes = obj.get("authStrikes").and_then(Value::as_u64).unwrap_or(0) + 1;
            obj.insert("authStrikes".into(), json!(strikes));
            if strikes >= 3 {
                obj.insert("problem".into(), json!("Z.ai rejected its token (HTTP 401)."));
                obj.insert("deathReason".into(), json!("authentication_error"));
            } else {
                obj.insert("cooldownUntil".into(), json!(now_ms.saturating_add(cooldown_ms)));
            }
        } else if is_quota(status, code, msg) {
            let q = obj.get("quotas").and_then(|qs| qs.get(model));
            let rem = q.and_then(|x| x.get("remaining")).and_then(Value::as_f64).unwrap_or(0.0);
            let resets = q.and_then(|x| x.get("resetsAt")).and_then(Value::as_u64).unwrap_or(0);
            let release_at = if rem > 0.0 {
                now_ms.saturating_add(600_000)
            } else if resets > now_ms {
                resets
            } else {
                now_ms.saturating_add(900_000)
            };
            let cap_code = if is_quota(0, code, "") { code } else { "MODEL_CAPPED" };
            set_cap(obj, release_at.saturating_sub(now_ms), cap_code);
            let ex = obj.entry("exhausted").or_insert_with(|| json!({}));
            if let Some(m) = ex.as_object_mut() {
                m.insert(model.to_owned(), json!(release_at));
            }
            if rem <= 0.0 && resets <= now_ms.saturating_add(1_000) {
                let strikes = obj.get("quotaStrikes").and_then(Value::as_u64).unwrap_or(0) + 1;
                obj.insert("quotaStrikes".into(), json!(strikes));
                let other_usable = obj
                    .get("quotas")
                    .and_then(Value::as_object)
                    .is_some_and(|qs| {
                        qs.iter().any(|(k, b)| {
                            k != model
                                && (b.get("remaining").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                                    || b.get("resetsAt").and_then(Value::as_u64).unwrap_or(0)
                                        > now_ms.saturating_add(1_000)
                                    || b.get("pendingRemaining")
                                        .and_then(Value::as_f64)
                                        .unwrap_or(0.0)
                                        > 0.0)
                        })
                    });
                if strikes >= 3 && !other_usable {
                    obj.insert("problem".into(), json!(format!("Exhausted: {model} quota exceeded")));
                }
            }
        } else if is_block(status, code, msg) {
            if is_client_not_supported(msg) {
                set_cap(obj, 120_000, "CLIENT_NOT_SUPPORTED");
            } else if is_suspended_account(msg) {
                let p: String = msg.chars().take(300).collect();
                obj.insert("problem".into(), json!(p));
                obj.insert("deathReason".into(), json!("account_suspended"));
                obj.insert("suspended".into(), json!(true));
            } else {
                set_cap(obj, blocked_cooldown_ms, "3012");
            }
        } else if status == 403 || status == 451 {
            let (dur, c) = if status == 451 {
                (600_000, "GEO_BLOCKED")
            } else {
                (300_000, "ENTITLEMENT_ERROR")
            };
            set_cap(obj, dur, c);
        } else if status == 429 || code == "rate_limit_error" {
            let wait_ms = retry_ms.max(cooldown_ms).clamp(1_000, 3_600_000);
            set_cap(obj, wait_ms, "RATE_LIMITED");
        } else if status >= 500 {
            obj.insert("cooldownUntil".into(), json!(now_ms.saturating_add(cooldown_ms)));
        }
        Ok::<_, ()>(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_and_headers_match_zcode_contract() {
        let reg = super::super::provider_registry::ProviderRegistry::default();
        assert_eq!(reg.zai.base_url, "https://zcode.z.ai/api/v1");
        assert_eq!(
            super::super::native_zai_client::zai_base_url(&json!({
                "providers": [{ "id": "zai", "baseUrl": "https://chat.z.ai/" }]
            })),
            "https://zcode.z.ai/api/v1"
        );
        assert_eq!(
            resolve_base_url(
                "https://zcode.z.ai/api/v1",
                &json!({ "providers": [{ "id": "zai", "baseUrl": "https://custom.z.ai/api/v1" }] })
            ),
            "https://custom.z.ai/api/v1"
        );
        assert_eq!(
            resolve_base_url("http://127.0.0.1:9999", &json!({})),
            "http://127.0.0.1:9999"
        );

        let h = build_zai_headers(
            "tok-1",
            "4.2.0",
            "sess-1",
            Some("extra-beta, mid-conversation-system-2026-04-07"),
        );
        assert!(!h.contains_key("x-device-mid"));
        assert_ne!(h["x-os-version"], "windows");
        assert_eq!(
            h["anthropic-beta"],
            "mid-conversation-system-2026-04-07,extra-beta"
        );
        assert_eq!(wire_model_id("glm-5.4"), "glm-5.4");
        assert_eq!(wire_model_id("GLM-5.4"), "glm-5.4");
        assert!(looks_like_edge_block(
            "<html><body>Attention Required! | Cloudflare</body></html>",
            403
        ));
    }

    #[tokio::test]
    async fn inspect_and_stream_classifies_inline_error_at_eof_without_trailing_blank_line() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/sse",
            axum::routing::get(|| async {
                (
                    axum::http::StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"11113\",\"message\":\"quota reached\"}}",
                )
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let pool = super::super::pool_coordinator::PoolCoordinator::new(
            super::super::pool_coordinator::PoolConfig::default(),
        );
        pool.upsert(super::super::pool_coordinator::PoolAccount {
            id: "z1".into(),
            access_token: "t".into(),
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
        let lease = pool.acquire(None, &[], 1_000).unwrap();
        let resp = reqwest::get(format!("http://{addr}/sse")).await.unwrap();
        let err = inspect_and_stream(resp, "GLM-5.4".into(), lease, 1_000)
            .await
            .unwrap_err();
        assert_eq!(err.0, 402);
        assert!(err.1.contains("11113"));
    }
}
