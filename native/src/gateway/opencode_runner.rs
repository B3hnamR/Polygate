//! End-to-end native Rust OpenCode Free request runner.
//! Combines BoringSSL `opencode_http`, `opencode_framing` (W3C trace + gzip + v2 session IDs),
//! `opencode_sessions` LRU, and `opencode_identity` gate headers with single-retry on 429.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::opencode_framing::{build_trace_headers, gzip_body};
use super::opencode_http::{self, Transport};
use super::opencode_identity::IdentityState;
use super::opencode_sessions::SessionCache;
use axum::{http::StatusCode, response::Response};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Mutex;

#[cfg(test)]
tokio::task_local! {
    pub(super) static SINGLE_ATTEMPT: ();
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub struct RequestSpec {
    pub url: String,
    pub exit: Exit,
    pub client_kind: String,
    pub project_id: String,
    pub user_agent: String,
    pub incoming_headers: BTreeMap<String, String>,
    pub body: Value,
    pub now_ms: u64,
}

fn clone_exit(exit: &Exit) -> Exit {
    match exit {
        Exit::Direct {} => Exit::Direct {},
        Exit::Proxy { url } => Exit::Proxy { url: url.clone() },
        Exit::Relay { url, key, avoid } => Exit::Relay {
            url: url.clone(),
            key: key.clone(),
            avoid: avoid.clone(),
        },
    }
}

/// Netlify's Lambda event body is UTF-8 text and corrupts binary gzip bytes
/// (replacing 0x8b with U+FFFD), so Netlify relay requests must carry plain JSON.
fn is_netlify_relay(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains(".netlify.app") || lower.contains("/.netlify/functions/")
}

fn uses_gzip(exit: &Exit) -> bool {
    !matches!(exit, Exit::Relay { url, .. } if is_netlify_relay(url))
}

fn build_transport(
    identity: &IdentityState,
    spec: &RequestSpec,
    session_id: &str,
    payload: &[u8],
    gzip: bool,
) -> Transport {
    let (mut gate_headers, _) = identity.build_gate_headers(
        &spec.user_agent,
        &spec.client_kind,
        &spec.project_id,
        session_id,
    );
    let (b3, traceparent) = build_trace_headers();
    gate_headers.insert("authorization".into(), "Bearer public".into());
    gate_headers.insert("content-type".into(), "application/json".into());
    if gzip {
        gate_headers.insert("content-encoding".into(), "gzip".into());
    }
    gate_headers.insert("accept".into(), "*/*".into());
    gate_headers.insert("b3".into(), b3);
    gate_headers.insert("traceparent".into(), traceparent);
    serde_json::from_value(serde_json::json!({
        "method": "POST",
        "headers": gate_headers,
        "bodyBase64": b64_encode(payload),
    }))
    .expect("valid opencode transport")
}

/// Dispatches an OpenCode Free chat request through BoringSSL, retrying once with a
/// fresh session ID on HTTP 429 before surfacing the refusal to the caller.
pub async fn send_chat_with_retry(
    identity: &IdentityState,
    sessions: &Mutex<SessionCache>,
    spec: RequestSpec,
) -> Result<(Response, String, bool), StatusCode> {
    let json_bytes = serde_json::to_vec(&spec.body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let use_gzip = uses_gzip(&spec.exit);
    // Compression is CPU-bound and the debug deflater builds large stack buffers.
    let (payload, gzip) = if use_gzip {
        let gz = tokio::task::spawn_blocking(move || gzip_body(&json_bytes))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        (gz, true)
    } else {
        (json_bytes, false)
    };
    let mut session_id = {
        let mut cache = sessions
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        cache.get_or_create(&spec.incoming_headers, Some(&spec.body), spec.now_ms)
    };
    let transport = build_transport(identity, &spec, &session_id, &payload, gzip);
    let first = opencode_http::send(clone_exit(&spec.exit), spec.url.clone(), transport).await?;
    #[cfg(test)]
    if SINGLE_ATTEMPT.try_with(|_| ()).is_ok() {
        return Ok((first, session_id, false));
    }
    if first.status() != StatusCode::TOO_MANY_REQUESTS {
        return Ok((first, session_id, false));
    }
    session_id = {
        let mut cache = sessions
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        cache.regenerate(
            &spec.incoming_headers,
            Some(&spec.body),
            &session_id,
            spec.now_ms,
        )
    };
    let retry_transport = build_transport(identity, &spec, &session_id, &payload, gzip);
    let second = opencode_http::send(spec.exit, spec.url, retry_transport).await?;
    Ok((second, session_id, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Request, http::HeaderMap, routing::post};
    use flate2::read::GzDecoder;
    use serde_json::json;
    use std::io::Read as _;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn sends_gzip_with_trace_and_retries_once_on_429_with_fresh_session() {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen_sessions = Arc::new(Mutex::new(Vec::<String>::new()));
        let hits_c = hits.clone();
        let seen_c = seen_sessions.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/inference/openai/v1/chat/completions",
            post(move |headers: HeaderMap, req: Request| {
                let hits = hits_c.clone();
                let seen = seen_c.clone();
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(headers["authorization"], "Bearer public");
                    assert_eq!(headers["content-encoding"], "gzip");
                    assert!(headers.contains_key("traceparent"));
                    assert!(headers.contains_key("b3"));
                    let sid = headers["x-opencode-session"].to_str().unwrap().to_owned();
                    assert_eq!(sid.len(), 30);
                    seen.lock().unwrap().push(sid);
                    let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                        .await
                        .unwrap();
                    let mut plain = String::new();
                    GzDecoder::new(body.as_ref())
                        .read_to_string(&mut plain)
                        .unwrap();
                    assert!(plain.contains("glm-5.3-flash"));
                    if n == 0 {
                        (StatusCode::TOO_MANY_REQUESTS, "retry").into_response()
                    } else {
                        (StatusCode::OK, "ok").into_response()
                    }
                }
            }),
        );
        use axum::response::IntoResponse as _;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let identity = IdentityState {
            version: "2.6.3".into(),
            user_agent: "opencode/latest/2.6.3/cli".into(),
            ..Default::default()
        };
        let sessions = Mutex::new(SessionCache::default());
        let mut incoming = BTreeMap::new();
        incoming.insert("x-session-id".into(), "conv-1".into());
        let (resp, final_sid, retried) = send_chat_with_retry(
            &identity,
            &sessions,
            RequestSpec {
                url: format!("http://{addr}/inference/openai/v1/chat/completions"),
                exit: Exit::Direct {},
                client_kind: "cli".into(),
                project_id: "proj-1".into(),
                user_agent: identity.user_agent.clone(),
                incoming_headers: incoming,
                body: json!({ "model": "glm-5.3-flash", "messages": [{ "role": "user", "content": "hi" }] }),
                now_ms: 1000,
            },
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(retried);
        let seen = seen_sessions.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_ne!(seen[0], seen[1]);
        assert_eq!(seen[1], final_sid);
    }

    #[test]
    fn netlify_relay_uses_plain_payload_without_content_encoding() {
        assert!(is_netlify_relay("https://example-relay.netlify.app/.netlify/functions/relay"));
        assert!(is_netlify_relay("https://custom.example/.netlify/functions/relay"));
        assert!(!is_netlify_relay("https://relay.vercel.app/api/relay"));
        let netlify = Exit::Relay {
            url: "https://relay.netlify.app/.netlify/functions/relay".into(),
            key: None, avoid: None,
        };
        assert!(!uses_gzip(&netlify));
        assert!(uses_gzip(&Exit::Direct {}));
        let vercel = Exit::Relay { url: "https://relay.vercel.app/api/relay".into(), key: None, avoid: None };
        assert!(uses_gzip(&vercel));
    }
}
