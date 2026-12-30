//! Native QwenWork streaming adapter for `qwenwork_service.rs`.
//! Matches `backend/providers/qwenwork/{provider,messages}.ts`:
//! exact `qwenApiHeaders`, `/v1/messages` (reusing `crate::providers::messages::MessagesStream`)
//! vs `/v1/chat/completions`, HTML WAF challenge detection, quota classification,
//! and live zero-buffer SSE streaming holding `AccountLease`.
use super::pool_coordinator::AccountLease;
use crate::providers::messages::MessagesStream;
use axum::body::{Body, Bytes};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use futures_util::StreamExt;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

const OPENAI_USER_AGENT: &str =
    "opencode/0.47.0-26112401 ai-sdk/provider-utils/4.0.23 runtime/node.js/22";
const ANTHROPIC_USER_AGENT: &str =
    "opencode/0.47.0-26112401 ai-sdk/provider-utils/4.0.27 runtime/node.js/22";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const ANTHROPIC_BETA: &str =
    "interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14";
const MAX_FIRST_EVENT_BYTES: usize = 64 * 1024;

pub fn session_affinity_for(session_id: &str) -> String {
    let hash = digest(&SHA256, session_id.as_bytes());
    let mut hex = String::with_capacity(28);
    hex.push_str("ses_");
    for b in &hash.as_ref()[..12] {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn build_qwen_headers(
    access: &str,
    session_id: &str,
    is_messages: bool,
    affinity: Option<&str>,
) -> HeaderMap {
    let aff = affinity
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| session_affinity_for(session_id));
    let mut pairs = vec![
        ("authorization", format!("Bearer {}", access.trim())),
        ("content-type", "application/json".to_owned()),
        ("accept", "*/*".to_owned()),
        ("accept-language", "*".to_owned()),
        ("sec-fetch-mode", "cors".to_owned()),
        (
            "user-agent",
            if is_messages {
                ANTHROPIC_USER_AGENT
            } else {
                OPENAI_USER_AGENT
            }
            .to_owned(),
        ),
        ("x-mm-client-request-source", "qwenwork_desktop".to_owned()),
        ("x-mm-device-type", "windows".to_owned()),
        ("x-qwenwork-app-mode", "standard".to_owned()),
        ("x-session-id", session_id.to_owned()),
        ("x-session-affinity", aff),
        ("x-mm-client-request-id", uuid::Uuid::new_v4().to_string()),
        (
            "x-mm-client-trace-id",
            uuid::Uuid::new_v4().simple().to_string(),
        ),
    ];
    if is_messages {
        pairs.push(("x-api-key", access.trim().to_owned()));
        pairs.push(("anthropic-version", ANTHROPIC_VERSION.to_owned()));
        pairs.push(("anthropic-beta", ANTHROPIC_BETA.to_owned()));
    }
    let mut h = HeaderMap::new();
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

pub fn build_qwen_messages_body(model: &str, chat: &Value) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    let mut system: Vec<Value> = Vec::new();
    let raw_msgs = chat
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for m in raw_msgs {
        let role_raw = m.get("role").and_then(Value::as_str).unwrap_or("user");
        let mut content = convert_blocks(m.get("content").unwrap_or(&Value::Null));
        if matches!(role_raw, "system" | "developer") {
            system.extend(content);
            continue;
        }
        let role = if role_raw == "assistant" {
            "assistant"
        } else {
            "user"
        };
        if role_raw == "tool" {
            let inner = if content.is_empty() {
                vec![json!({ "type": "text", "text": "" })]
            } else {
                content
            };
            content = vec![json!({
                "type": "tool_result",
                "tool_use_id": m.get("tool_call_id").cloned().unwrap_or(Value::Null),
                "content": inner,
            })];
        }
        if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let raw_args = call.pointer("/function/arguments");
                let input = match raw_args {
                    Some(Value::String(s)) => serde_json::from_str::<Value>(if s.is_empty() {
                        "{}"
                    } else {
                        s
                    })
                    .unwrap_or_else(|_| json!({ "raw": s })),
                    Some(v) => v.clone(),
                    None => json!({}),
                };
                let input = if input.is_object() { input } else { json!({ "value": input }) };
                content.push(json!({
                    "type": "tool_use",
                    "id": call.get("id").cloned().unwrap_or(Value::Null),
                    "name": call.pointer("/function/name").cloned().unwrap_or(Value::Null),
                    "input": input,
                }));
            }
        }
        if content.is_empty() {
            content.push(json!({ "type": "text", "text": "" }));
        }
        if let Some(last) = messages.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            arr.extend(content);
        } else {
            messages.push(json!({ "role": role, "content": content }));
        }
    }
    let max_tokens = chat
        .get("max_tokens")
        .or_else(|| chat.get("max_completion_tokens"))
        .cloned()
        .unwrap_or_else(|| json!(16384));
    let mut out = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "max_tokens": max_tokens,
    });
    if !system.is_empty() {
        out["system"] = Value::Array(system);
    }
    if let Some(stop) = chat.get("stop") {
        out["stop_sequences"] = if stop.is_array() {
            stop.clone()
        } else {
            json!([stop])
        };
    }
    for key in ["temperature", "top_p", "thinking"] {
        if let Some(v) = chat.get(key).filter(|v| !v.is_null()) {
            out[key] = v.clone();
        }
    }
    if model == "qwen4-max"
        && let Some(effort) = chat
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .filter(|e| matches!(*e, "low" | "medium" | "high"))
    {
        out["output_config"] = json!({ "effort": effort });
    }
    if let Some(tools) = chat.get("tools").and_then(Value::as_array).filter(|t| !t.is_empty()) {
        out["tools"] = Value::Array(
            tools
                .iter()
                .map(|t| {
                    let f = t.get("function").unwrap_or(t);
                    json!({
                        "name": f.get("name").cloned().unwrap_or(Value::Null),
                        "description": f.get("description").cloned().unwrap_or(Value::Null),
                        "input_schema": f.get("parameters").cloned().unwrap_or_else(|| json!({"type":"object","properties":{}})),
                    })
                })
                .collect(),
        );
        if let Some(choice) = chat.get("tool_choice") {
            out["tool_choice"] = if let Some(name) = choice.pointer("/function/name") {
                json!({ "type": "tool", "name": name })
            } else if choice.as_str() == Some("required") {
                json!({ "type": "any" })
            } else {
                choice.clone()
            };
        }
    }
    out
}

fn convert_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::String(s) if !s.is_empty() => vec![json!({ "type": "text", "text": s })],
        Value::Array(arr) => arr
            .iter()
            .filter_map(|b| {
                if let Some(s) = b.as_str() {
                    return Some(json!({ "type": "text", "text": s }));
                }
                let kind = b.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(kind, "text" | "input_text") {
                    return Some(json!({
                        "type": "text",
                        "text": b.get("text").and_then(Value::as_str).unwrap_or(""),
                    }));
                }
                if kind == "image_url" {
                    let url = b
                        .pointer("/image_url/url")
                        .or_else(|| b.get("image_url"))
                        .and_then(Value::as_str)?;
                    if let Some(rest) = url.strip_prefix("data:")
                        && let Some((media, data)) = rest.split_once(";base64,")
                    {
                        return Some(json!({
                            "type": "image",
                            "source": { "type": "base64", "media_type": media, "data": data },
                        }));
                    }
                    if url.starts_with("http://") || url.starts_with("https://") {
                        return Some(json!({
                            "type": "image",
                            "source": { "type": "url", "url": url },
                        }));
                    }
                }
                None
            })
            .collect(),
        _ => Vec::new(),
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

pub fn is_empty_balance(status: u16, text: &str) -> bool {
    if status == 402 {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    [
        "balance_insufficient",
        "insufficient_balance",
        "insufficient balance",
        "insufficient_quota",
        "insufficient quota",
        "quota_exceeded",
        "quota exceeded",
        "balance is not enough",
        "out of credits",
    ]
    .iter()
    .any(|p| lower.contains(p))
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
    block
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(|r| r.trim_start_matches(' ')))
        .collect::<Vec<_>>()
        .join("\n")
}

pub type StreamReject = Box<(u16, String, AccountLease)>;

/// Streams a QwenWork response live as OpenAI chat SSE while holding `lease`.
/// Converts Anthropic Messages SSE events when `is_messages` is true.
pub async fn inspect_and_stream(
    response: reqwest::Response,
    client_model: String,
    is_messages: bool,
    lease: AccountLease,
    now_ms: u64,
) -> Result<Body, StreamReject> {
    let ct = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("text/html") {
        let _ = response.text().await;
        return Err(Box::new((
            502,
            json!({ "error": { "message": "QwenWork returned an HTML WAF challenge page.", "type": "server_error", "code": "waf_challenge" } }).to_string(),
            lease,
        )));
    }
    if !ct.contains("text/event-stream") {
        let text = response.text().await.unwrap_or_default();
        if is_waf_html(&ct, &text) {
            return Err(Box::new((
                502,
                json!({ "error": { "message": "QwenWork returned an HTML WAF challenge page.", "type": "server_error", "code": "waf_challenge" } }).to_string(),
                lease,
            )));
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

    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(now_ms / 1000, |d| d.as_secs());
    let mut stream = response.bytes_stream();
    let mut conv = is_messages.then(|| MessagesStream::new(client_model, created, true));
    let mut buf = String::new();
    let mut initial_out = Vec::<u8>::new();
    let mut decided = false;

    while !decided && buf.len() < MAX_FIRST_EVENT_BYTES {
        let next = stream.next().await;
        let eof = match next {
            Some(Ok(chunk)) => {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                false
            }
            Some(Err(e)) => {
                return Err(Box::new((
                    502,
                    format!("QwenWork stream error: {}", e.without_url()),
                    lease,
                )));
            }
            None => true,
        };
        while let Some((idx, sep)) = find_sse_boundary(&buf) {
            let block = buf[..idx].to_owned();
            buf = buf[idx + sep..].to_owned();
            let data = sse_data(&block);
            let trimmed = data.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(c) = conv.as_mut() {
                let Ok(event) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");
                if ev_type == "ping" {
                    continue;
                }
                if ev_type == "error" || (ev_type.is_empty() && event.get("error").is_some()) {
                    let st = if is_empty_balance(0, trimmed) { 402 } else { 502 };
                    return Err(Box::new((st, trimmed.to_owned(), lease)));
                }
                if let Ok(Some(chunk)) = c.feed(event) {
                    initial_out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
                }
            } else {
                if let Ok(obj) = serde_json::from_str::<Value>(trimmed)
                    && obj.get("error").is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
                {
                    let st = if is_empty_balance(0, trimmed) { 402 } else { 502 };
                    return Err(Box::new((st, trimmed.to_owned(), lease)));
                }
                initial_out.extend_from_slice(format!("{block}\n\n").as_bytes());
            }
            decided = true;
            break;
        }
        if eof && !decided {
            lease.finish_ok(now_ms);
            return Ok(Body::from(initial_out));
        }
    }

    struct RelayState<S> {
        stream: S,
        conv: Option<MessagesStream>,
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
        conv,
        buf,
        pending: initial_out,
        lease: Some(lease),
        now_ms,
        done: false,
    };
    let out_stream = futures_util::stream::unfold(state, |mut st| async move {
        if !st.pending.is_empty() {
            return Some((
                Ok::<_, std::io::Error>(Bytes::from(std::mem::take(&mut st.pending))),
                st,
            ));
        }
        if st.done {
            return None;
        }
        loop {
            if let Some(c) = st.conv.as_mut() {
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
                    match c.feed(event) {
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
                            return Some((Ok(Bytes::from(format!("data: {err_obj}\n\n"))), st));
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
            } else if !st.buf.is_empty() {
                return Some((Ok(Bytes::from(std::mem::take(&mut st.buf))), st));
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
                    return None;
                }
            }
        }
    });
    Ok(Body::from_stream(out_stream))
}

#[cfg(test)]
#[test]
fn messages_preserve_remote_vision_tool_arrays_and_empty_results() {
    let chat = json!({"messages":[
        {"role":"system","content":"Be brief"},
        {"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.invalid/image"}}]},
        {"role":"assistant","tool_calls":[
            {"id":"abc","function":{"name":"weather","arguments":"{}"}},
            {"id":"arr","function":{"name":"list","arguments":"[1,2]"}}
        ]},
        {"role":"tool","tool_call_id":"abc","content":""},
        {"role":"user","content":""}
    ]});
    let body = build_qwen_messages_body("fixture", &chat);
    assert_eq!(body["system"][0]["text"], "Be brief");
    let messages = &body["messages"];
    assert_eq!(messages[0]["content"][0]["type"], "image");
    assert_eq!(messages[1]["content"][0]["type"], "tool_use");
    assert_eq!(messages[1]["content"][0]["input"], json!({}));
    assert_eq!(messages[1]["content"][1]["input"], json!({"value":[1,2]}));
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "abc");
    assert_eq!(messages[2]["content"][0]["content"], json!([{"type":"text","text":""}]));
    assert_eq!(messages[2]["content"][1], json!({"type":"text","text":""}));
}
