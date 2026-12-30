//! Native DeepAI streaming adapter for `deepai_service.rs`.
//! Reuses `crate::providers::deepai::{responses, ResponsesStream}` with exact
//! `buildDeepaiHeaders`, `/deepai_code/{chat/completions,responses}` routing,
//! WAF/quota/lane/error classification, first-event SSE inspection, and live streaming.
use super::pool_coordinator::AccountLease;
use crate::providers::deepai::ResponsesStream;
use axum::body::{Body, Bytes};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use futures_util::StreamExt;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::fmt::Write;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEEPAI_PATH_PREFIX: &str = "/deepai_code";
pub const DEEPAI_DEFAULT_LANE: &str = "9";
pub const DEEPAI_APP_VERSION: &str = "0.3.54";
const MAX_FIRST_EVENT_BYTES: usize = 64 * 1024;
static PROCESS_START_SEC: OnceLock<u64> = OnceLock::new();
static PROCESS_INSTANCE_HEX: OnceLock<String> = OnceLock::new();

pub fn deepai_model_url(base_url: &str, sub_path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let suffix = if sub_path.starts_with('/') {
        sub_path.to_owned()
    } else {
        format!("/{sub_path}")
    };
    if base.ends_with(DEEPAI_PATH_PREFIX) {
        format!("{base}{suffix}")
    } else {
        format!("{base}{DEEPAI_PATH_PREFIX}{suffix}")
    }
}

pub fn process_instance() -> &'static str {
    PROCESS_INSTANCE_HEX.get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
}

fn process_uptime_secs() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let start = *PROCESS_START_SEC.get_or_init(|| now);
    now.saturating_sub(start)
}

pub fn machine_fingerprint(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let hash = digest(&SHA256, trimmed.to_ascii_lowercase().as_bytes());
    let mut hex = String::with_capacity(hash.as_ref().len() * 2);
    for b in hash.as_ref() {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[allow(clippy::too_many_arguments)]
pub fn build_deepai_headers(
    api_key: &str,
    lane: &str,
    machine_id: Option<&str>,
    affinity: Option<&str>,
    proof: Option<&str>,
    check_in_nonce: Option<&str>,
    include_check_in: bool,
) -> HeaderMap {
    let mut h = HeaderMap::new();
    let lane_val = if lane.trim().is_empty() {
        DEEPAI_DEFAULT_LANE
    } else {
        lane.trim()
    };
    let mut pairs = vec![
        ("content-type", "application/json".to_owned()),
        ("x-deepai-code-theos", lane_val.to_owned()),
        ("x-deepai-code-instance", process_instance().to_owned()),
        ("user-agent", "node".to_owned()),
        ("accept", "*/*".to_owned()),
        ("accept-language", "*".to_owned()),
        ("sec-fetch-mode", "cors".to_owned()),
    ];
    if let Some(fp) = machine_id.map(machine_fingerprint).filter(|s| !s.is_empty()) {
        pairs.push(("x-deepai-code-machine", fp));
    }
    if !api_key.trim().is_empty() {
        pairs.push(("api-key", api_key.trim().to_owned()));
    }
    if let Some(aff) = affinity.filter(|s| !s.trim().is_empty()) {
        pairs.push(("x-session-affinity", aff.trim().to_owned()));
    }
    if let Some(p) = proof.filter(|s| !s.trim().is_empty()) {
        pairs.push(("x-deepai-code-proof", p.trim().to_owned()));
    }
    if include_check_in {
        if let Some(nonce) = check_in_nonce.filter(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit())) {
            pairs.push(("x-deepai-code-check-in", nonce.to_owned()));
        }
        let up = process_uptime_secs();
        pairs.push(("x-deepai-code-beacon", format!("v={DEEPAI_APP_VERSION};up={up};pi=0")));
    }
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

pub fn build_outbound_body(upstream_model: &str, chat: &Value, is_responses: bool) -> Value {
    if is_responses {
        crate::providers::deepai::responses(upstream_model, chat)
    } else {
        let mut out = chat.clone();
        if let Some(obj) = out.as_object_mut() {
            obj.insert("model".into(), Value::String(upstream_model.to_owned()));
            obj.insert("stream".into(), Value::Bool(true));
        }
        out
    }
}

pub fn is_waf_html(content_type: &str, text: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("text/html") {
        return true;
    }
    let start = text.trim_start_matches('\u{feff}').trim_start().to_ascii_lowercase();
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

pub fn is_quota_error(status: u16, text: &str) -> bool {
    if status == 402 {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("too many requests today")
        || lower.contains("theos_exhausted")
        || lower.contains("insufficient quota")
        || lower.contains("daily quota")
        || lower.contains("quota exhausted")
}

pub fn is_blocked_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("email_unverified") || lower.contains("social_login_required")
}

pub fn is_lane_error(status: u16, text: &str) -> bool {
    status == 426 || text.to_ascii_lowercase().contains("lane_version_unsupported")
}

pub fn retry_after_ms(headers: &HeaderMap) -> u64 {
    headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(0, |s| s.saturating_mul(1000).min(30_000))
}

fn find_sse_boundary(bytes: &[u8]) -> Option<(usize, usize)> {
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
    block
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(|rest| rest.trim_start_matches(' ')))
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_inline_error(data: &str) -> Option<String> {
    let obj: Value = serde_json::from_str(data.trim()).ok()?;
    let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if ev_type == "response.failed" || ev_type == "error" || obj.get("error").is_some_and(|v| !v.is_null() && v != &Value::Bool(false)) {
        let err_obj = obj
            .pointer("/response/error")
            .filter(|v| !v.is_null())
            .cloned()
            .or_else(|| obj.get("error").filter(|v| !v.is_null()).cloned())
            .unwrap_or_else(|| {
                json!({
                    "message": obj.get("message").and_then(Value::as_str).unwrap_or("Upstream stream error")
                })
            });
        return Some(json!({ "error": err_obj }).to_string());
    }
    None
}

fn encode_chunks(chunks: Vec<Value>, out: &mut Vec<u8>) {
    for chunk in chunks {
        out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
    }
}

pub type StreamReject = Box<(u16, String, AccountLease)>;

/// Inspects the start of a DeepAI response, rejecting inline errors so the caller
/// can rotate accounts, and returning a live OpenAI chat SSE `Body` holding `lease`
/// until stream completion or drop.
pub async fn inspect_and_stream(
    response: reqwest::Response,
    client_model: String,
    is_responses: bool,
    lease: AccountLease,
    now_ms: u64,
) -> Result<Body, StreamReject> {
    let ct = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_sse = ct.contains("text/event-stream");
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(now_ms / 1000, |d| d.as_secs());

    if !is_sse {
        let text = response.text().await.unwrap_or_default();
        if is_waf_html(&ct, &text) {
            return Err(Box::new((502, text, lease)));
        }
        if is_responses {
            let Ok(doc) = serde_json::from_str::<Value>(&text) else {
                return Err(Box::new((
                    502,
                    json!({ "error": { "message": "DeepAI returned invalid JSON" } }).to_string(),
                    lease,
                )));
            };
            if doc.get("error").is_some_and(|v| !v.is_null()) {
                return Err(Box::new((502, text, lease)));
            }
            let mut conv = ResponsesStream::new(client_model, created);
            let mut out = Vec::new();
            encode_chunks(conv.feed_json(&doc), &mut out);
            out.extend_from_slice(b"data: [DONE]\n\n");
            lease.finish_ok(now_ms);
            return Ok(Body::from(out));
        }
        let body = if text.trim_start().starts_with("data:") {
            text
        } else {
            match super::native_reply::json_as_stream(&text) {
                Ok(sse) => sse,
                Err(e) => return Err(Box::new((502, e, lease))),
            }
        };
        lease.finish_ok(now_ms);
        return Ok(Body::from(body));
    }

    let mut stream = response.bytes_stream();
    let mut conv = is_responses.then(|| ResponsesStream::new(client_model, created));
    let mut buf = Vec::new();
    let mut initial_out = Vec::<u8>::new();
    let mut decided = false;

    while !decided && buf.len() < MAX_FIRST_EVENT_BYTES {
        let next = stream.next().await;
        let eof = match next {
            Some(Ok(chunk)) => {
                buf.extend_from_slice(&chunk);
                false
            }
            Some(Err(e)) => {
                return Err(Box::new((502, format!("DeepAI stream error: {}", e.without_url()), lease)));
            }
            None => true,
        };
        while let Some((idx, sep)) = find_sse_boundary(&buf) {
            let block = String::from_utf8_lossy(&buf[..idx]).into_owned();
            buf = buf[idx + sep..].to_owned();
            let data = sse_data(&block);
            let trimmed = data.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(err_raw) = extract_inline_error(trimmed) {
                return Err(Box::new((502, err_raw, lease)));
            }
            if trimmed == "[DONE]" {
                if let Some(c) = conv.as_mut() {
                    encode_chunks(c.finish(), &mut initial_out);
                }
                initial_out.extend_from_slice(b"data: [DONE]\n\n");
                lease.finish_ok(now_ms);
                return Ok(Body::from(initial_out));
            }
            if let Some(c) = conv.as_mut() {
                if let Ok(obj) = serde_json::from_str::<Value>(trimmed) {
                    let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(ev_type, "response.created" | "response.in_progress") {
                        continue;
                    }
                    encode_chunks(c.feed_event(&obj), &mut initial_out);
                    if c.is_done() {
                        initial_out.extend_from_slice(b"data: [DONE]\n\n");
                        lease.finish_ok(now_ms);
                        return Ok(Body::from(initial_out));
                    }
                    if initial_out.is_empty() { continue; }
                } else { continue; }
            } else {
                initial_out.extend_from_slice(format!("{block}\n\n").as_bytes());
            }
            decided = true;
            break;
        }
        if eof && !decided {
            if buf.trim_ascii().is_empty() {
                return Err(Box::new((502, "DeepAI returned no chat events.".into(), lease)));
            }
            {
                let data = sse_data(&String::from_utf8_lossy(&buf));
                if let Some(err_raw) = extract_inline_error(&data) {
                    return Err(Box::new((502, err_raw, lease)));
                }
                if let Some(c) = conv.as_mut() {
                    if let Ok(obj) = serde_json::from_str::<Value>(data.trim()) {
                        encode_chunks(c.feed_event(&obj), &mut initial_out);
                    }
                    if !c.is_done() {
                        lease.finish_fail(502, false, 0, now_ms);
                        return Ok(Body::from(initial_out));
                    }
                    initial_out.extend_from_slice(b"data: [DONE]\n\n");
                } else {
                    initial_out.extend_from_slice(&buf);
                }
            }
            lease.finish_ok(now_ms);
            return Ok(Body::from(initial_out));
        }
    }

    struct RelayState<S> {
        stream: S,
        conv: Option<ResponsesStream>,
        buf: Vec<u8>,
        pending: Vec<u8>,
        lease: Option<AccountLease>,
        now_ms: u64,
        done: bool,
    }
    // Dropping an unfinished stream releases its lease without crediting success.
    let state = RelayState {
        stream,
        conv,
        buf,
        pending: initial_out,
        lease: Some(lease),
        now_ms,
        done: false,
    };
    let out_stream = futures_util::stream::unfold(state, |mut st| async move {
        if !st.pending.is_empty() {
            return Some((Ok::<_, std::io::Error>(Bytes::from(std::mem::take(&mut st.pending))), st));
        }
        if st.done {
            return None;
        }
        loop {
            if let Some(c) = st.conv.as_mut() {
                while let Some((idx, sep)) = find_sse_boundary(&st.buf) {
                    let block = String::from_utf8_lossy(&st.buf[..idx]).into_owned();
                    st.buf = st.buf[idx + sep..].to_owned();
                    let data = sse_data(&block);
                    let trimmed = data.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if trimmed == "[DONE]" {
                        encode_chunks(c.finish(), &mut st.pending);
                        st.pending.extend_from_slice(b"data: [DONE]\n\n");
                        st.done = true;
                        if let Some(l) = st.lease.take() {
                            l.finish_ok(st.now_ms);
                        }
                        return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                    }
                    if let Ok(obj) = serde_json::from_str::<Value>(trimmed) {
                        encode_chunks(c.feed_event(&obj), &mut st.pending);
                        if c.is_error() {
                            st.done = true;
                            if let Some(l) = st.lease.take() {
                                l.finish_fail(502, false, 0, st.now_ms);
                            }
                            return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                        }
                        if c.is_done() {
                            st.pending.extend_from_slice(b"data: [DONE]\n\n");
                            st.done = true;
                            if let Some(l) = st.lease.take() {
                                l.finish_ok(st.now_ms);
                            }
                            return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                        }
                        if !st.pending.is_empty() {
                            return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                        }
                    }
                }
            } else if !st.buf.is_empty() {
                let raw = std::mem::take(&mut st.buf);
                if extract_inline_error(&sse_data(&String::from_utf8_lossy(&raw))).is_some()
                    && let Some(l) = st.lease.take()
                {
                    l.finish_fail(502, false, 0, st.now_ms);
                }
                return Some((Ok(Bytes::from(raw)), st));
            }
            match st.stream.next().await {
                Some(Ok(chunk)) => st.buf.extend_from_slice(&chunk),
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
                    if let Some(c) = st.conv.as_mut() {
                        if !st.buf.trim_ascii().is_empty()
                            && let Ok(obj) = serde_json::from_str::<Value>(sse_data(&String::from_utf8_lossy(&st.buf)).trim())
                        {
                            encode_chunks(c.feed_event(&obj), &mut st.pending);
                        }
                        if c.is_done() && !c.is_error() {
                            st.pending.extend_from_slice(b"data: [DONE]\n\n");
                        } else if let Some(l) = st.lease.take() {
                            l.finish_fail(502, false, 0, st.now_ms);
                        }
                    }
                    if let Some(l) = st.lease.take() {
                        l.finish_ok(st.now_ms);
                    }
                    if !st.pending.is_empty() {
                        return Some((Ok(Bytes::from(std::mem::take(&mut st.pending))), st));
                    }
                    return None;
                }
            }
        }
    });
    Ok(Body::from_stream(out_stream))
}

#[cfg(test)]
#[path = "deepai_stream_tests.rs"]
mod tests;
