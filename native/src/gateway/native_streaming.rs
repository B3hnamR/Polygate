//! Zero-buffering native Rust SSE streaming relay for Bun-free inference.
//! Supports raw OpenAI SSE passthrough, Responses SSE -> OpenAI chunk translation,
//! and Anthropic `content_block_delta` projection with proper anti-buffering headers.
#![allow(dead_code)]
use super::opencode_sse::ResponsesSseTranslator;
use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn sse_headers(resp: &mut Response, model_id: &str) {
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    if let Ok(mv) = HeaderValue::from_str(model_id) {
        h.insert("x-polygate-model", mv);
    }
}

/// Streams a raw upstream `reqwest::Response` byte-for-byte with SSE headers.
pub fn passthrough_sse(upstream: reqwest::Response, model_id: &str) -> Response {
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
    let stream = upstream
        .bytes_stream()
        .map(|chunk| chunk.map_err(|e| std::io::Error::other(e.to_string())));
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    sse_headers(&mut resp, model_id);
    resp
}

/// Streams an Axum `Body` (e.g. from BoringSSL `opencode_http`) directly with SSE headers.
pub fn passthrough_body(status: StatusCode, body: Body, model_id: &str) -> Response {
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    sse_headers(&mut resp, model_id);
    resp
}

/// Translates a collected or chunked Responses SSE payload into OpenAI chat chunks.
pub fn translate_responses_sse_bytes(
    raw: &[u8],
    completion_id: &str,
    model_id: &str,
    created: u64,
    alias_to_original: BTreeMap<String, String>,
) -> String {
    let mut tx = ResponsesSseTranslator::new(completion_id, model_id, created, alias_to_original);
    let mut out = String::new();
    for line in String::from_utf8_lossy(raw).lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        match tx.push_data(data) {
            Ok(frames) => {
                for f in frames {
                    out.push_str(&f);
                }
            }
            Err(err) => {
                let ev = json!({ "error": { "message": err, "type": "server_error" } });
                out.push_str(&format!("data: {ev}\n\ndata: [DONE]\n\n"));
                break;
            }
        }
    }
    out
}

/// Projects an OpenAI `chat.completion.chunk` text delta into Anthropic SSE format.
pub fn format_anthropic_delta(text: &str) -> Bytes {
    let payload = json!({
        "type": "content_block_delta",
        "index": 0,
        "delta": { "type": "text_delta", "text": text },
    });
    Bytes::from(format!("event: content_block_delta\ndata: {payload}\n\n"))
}

pub fn format_anthropic_stop() -> Bytes {
    let payload = json!({ "type": "message_stop" });
    Bytes::from(format!("event: message_stop\ndata: {payload}\n\n"))
}

/// Wraps an OpenAI chat reply string into a single SSE stream frame + `[DONE]`.
pub fn single_chunk_sse(model_id: &str, text: &str) -> Response {
    let chunk = json!({
        "id": "chatcmpl-native",
        "object": "chat.completion.chunk",
        "model": model_id,
        "choices": [{ "index": 0, "delta": { "role": "assistant", "content": text }, "finish_reason": "stop" }],
    });
    let payload = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    let mut resp = Response::new(Body::from(payload));
    *resp.status_mut() = StatusCode::OK;
    sse_headers(&mut resp, model_id);
    resp
}

/// Collects OpenAI Chat Completions SSE (`data: {...}`) back into a single JSON
/// `chat.completion` payload so non-streaming callers can still send `stream: true` upstream.
pub fn collect_sse_to_chat_completion(model_id: &str, raw: &str) -> String {
    if !raw.contains("\ndata:") && !raw.starts_with("data:") {
        return raw.to_owned();
    }
    let mut id = "chatcmpl-native".to_owned();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut finish_reason = Value::String("stop".to_owned());
    let mut usage: Option<Value> = None;
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(eid) = ev.get("id").and_then(Value::as_str)
            && !eid.is_empty()
        {
            id = eid.to_owned();
        }
        if let Some(u) = ev.get("usage").filter(|u| u.is_object()) {
            usage = Some(u.clone());
        }
        if let Some(choice) = ev.get("choices").and_then(|c| c.get(0)) {
            if let Some(fr) = choice.get("finish_reason").filter(|v| !v.is_null()) {
                finish_reason = fr.clone();
            }
            if let Some(delta) = choice.get("delta") {
                if let Some(c) = delta.get("content").and_then(Value::as_str) {
                    content.push_str(c);
                }
                if let Some(r) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                {
                    reasoning.push_str(r);
                }
            }
        }
    }
    let mut message = serde_json::Map::new();
    message.insert("role".into(), json!("assistant"));
    message.insert("content".into(), json!(content));
    if !reasoning.is_empty() {
        message.insert("reasoning_content".into(), json!(reasoning));
    }
    let mut doc = serde_json::Map::new();
    doc.insert("id".into(), json!(id));
    doc.insert("object".into(), json!("chat.completion"));
    doc.insert("model".into(), json!(model_id));
    doc.insert(
        "choices".into(),
        json!([{ "index": 0, "message": Value::Object(message), "finish_reason": finish_reason }]),
    );
    if let Some(u) = usage {
        doc.insert("usage".into(), u);
    }
    Value::Object(doc).to_string()
}

pub fn extract_text_from_reply(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| raw.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn streams_sse_chunks_live_and_translates_responses_and_anthropic_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/sse",
            get(|| async {
                let body =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n";
                ([(header::CONTENT_TYPE, "text/event-stream")], body)
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let upstream = reqwest::get(format!("http://{addr}/sse")).await.unwrap();
        let resp = passthrough_sse(upstream, "kilo/free-1");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["x-polygate-model"], "kilo/free-1");
        assert_eq!(resp.headers()["x-accel-buffering"], "no");
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("\"content\":\"hi\""));

        let converted = translate_responses_sse_bytes(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"yo\"}\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n",
            "c1",
            "glm-5.3-flash",
            100,
            BTreeMap::new(),
        );
        assert!(converted.contains("\"content\":\"yo\""));
        assert!(converted.contains("data: [DONE]"));

        let anth = format_anthropic_delta("ok");
        assert!(String::from_utf8_lossy(&anth).contains("event: content_block_delta"));
        assert!(String::from_utf8_lossy(&format_anthropic_stop()).contains("event: message_stop"));
    }
}
