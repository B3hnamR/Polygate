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

pub fn wire_model_id(model: &str) -> &str {
    if model == "GLM-5.4" { "glm-5.4" } else { model }
}

pub fn model_output_cap(model: &str) -> u64 {
    if model.eq_ignore_ascii_case("glm-5.4") {
        GLM54_MAX_OUTPUT
    } else {
        DEFAULT_MAX_OUTPUT
    }
}

pub fn build_zai_headers(token: &str, device_mid: &str, ver: &str, session_id: &str) -> HeaderMap {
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
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let pairs = [
        ("accept", "*/*".to_owned()),
        ("accept-language", "*".to_owned()),
        ("content-type", "application/json".to_owned()),
        ("http-referer", "https://zcode.z.ai".to_owned()),
        ("sec-fetch-mode", "cors".to_owned()),
        ("anthropic-version", "2023-06-01".to_owned()),
        ("anthropic-beta", "mid-conversation-system-2026-04-07".to_owned()),
        ("authorization", format!("Bearer {clean}")),
        ("x-api-key", clean.to_owned()),
        ("user-agent", ua),
        ("x-client-language", client_language()),
        ("x-client-timezone", client_timezone()),
        ("x-os-category", os_cat.to_owned()),
        ("x-os-version", std::env::consts::OS.to_owned()),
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
    let harness = settings
        .pointer("/zai/bootstrapHarness")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let policy = if model.eq_ignore_ascii_case("glm-5.4") {
        settings
            .pointer("/zai/glm54Reasoning")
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

fn map_inline_error_status(code: &str, msg: &str) -> u16 {
    if is_block(0, code, msg) {
        403
    } else if is_quota(0, code, msg) {
        402
    } else if is_overload(code) {
        529
    } else if code == "authentication_error" {
        401
    } else if code == "permission_error" {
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
        while let Some((idx, sep)) = find_sse_boundary(&buf) {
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
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        l.finish_ok(st.now_ms);
                    }
                    return Some((Ok(Bytes::from_static(b"data: [DONE]\n\n")), st));
                }
            }
        }
    });
    Ok(Body::from_stream(out_stream))
}
