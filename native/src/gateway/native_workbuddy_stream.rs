//! Native WorkBuddy streaming adapter for `workbuddy_service.rs`.
//! Matches `backend/providers/workbuddy/{accounts,provider}.ts`:
//! site-aware origin & `x-domain` header, `cn:`/`global:` region matching & stripping,
//! reactive `401` refresh retry, first-event inline error inspection, and live zero-buffer
//! SSE streaming holding `AccountLease`.
use super::pool_coordinator::AccountLease;
use axum::body::{Body, Bytes};
use axum::http::header;
use futures_util::StreamExt;
use serde_json::{Value, json};

const MAX_FIRST_EVENT_BYTES: usize = 64 * 1024;
const MAX_MID_EVENT_BYTES: usize = 256 * 1024;

pub fn site_origin(site: &str) -> Option<(&'static str, &'static str)> {
    match site {
        "intl" => Some(("https://www.codebuddy.ai", "www.codebuddy.ai")),
        "cn" => Some(("https://www.workbuddy.cn", "www.workbuddy.cn")),
        "workbuddy" => Some(("https://www.workbuddy.ai", "www.workbuddy.ai")),
        _ => None,
    }
}

pub fn split_region_model(upstream_model: &str) -> (Option<&'static str>, &str) {
    if let Some(rest) = upstream_model.strip_prefix("cn:") {
        (Some("cn"), rest)
    } else if let Some(rest) = upstream_model.strip_prefix("global:") {
        (Some("global"), rest)
    } else {
        (None, upstream_model)
    }
}

pub fn account_region(site: &str) -> &'static str {
    if site == "cn" { "cn" } else { "global" }
}

pub(super) fn wb_account_supports_model(acct: &Value, model_id: &str) -> bool {
    if model_id.is_empty() {
        return true;
    }
    let (req_reg, wire_model) = split_region_model(model_id);
    let site = acct.get("site").and_then(Value::as_str).unwrap_or("");
    if let Some(r) = req_reg
        && !site.is_empty()
        && account_region(site) != r
    {
        return false;
    }
    if let Some(models) = acct.get("models").and_then(Value::as_array)
        && !models.is_empty()
    {
        return models.iter().filter_map(Value::as_str).any(|m| {
            m == model_id
                || m == wire_model
                || m.strip_prefix("cn:")
                    .or_else(|| m.strip_prefix("global:"))
                    == Some(wire_model)
        });
    }
    true
}

pub fn is_exhausted_error(status: u16, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    // Transient concurrency throttle is not credit exhaustion; the account stays usable.
    if lower.contains("tm.00001041") {
        return false;
    }
    if status == 402 {
        return true;
    }
    lower.contains("insufficient_credit")
        || lower.contains("insufficient credit")
        || lower.contains("quota_exceeded")
        || lower.contains("balance is not enough")
        || lower.contains("tm.00001050")
}

fn find_sse_boundary_bytes(bytes: &[u8]) -> Option<(usize, usize)> {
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

fn utf8_safe_prefix_len(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(e) => {
            if e.error_len().is_none() {
                e.valid_up_to()
            } else {
                bytes.len()
            }
        }
    }
}

fn sse_data(block: &str) -> String {
    block
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(|r| r.trim_start_matches(' ')))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_error_code(code: &Value) -> bool {
    if let Some(n) = code.as_i64() {
        return n != 0;
    }
    if let Some(s) = code.as_str() {
        let t = s.trim();
        return !t.is_empty()
            && t != "0"
            && !t.eq_ignore_ascii_case("ok")
            && !t.eq_ignore_ascii_case("success");
    }
    false
}

fn json_inline_error(text: &str) -> Option<String> {
    let obj: Value = serde_json::from_str(text.trim()).ok()?;
    let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if ev_type == "error"
        || obj
            .get("error")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
        || obj.get("code").is_some_and(is_error_code)
    {
        return Some(text.to_owned());
    }
    None
}

fn extract_inline_error(data: &str) -> Option<String> {
    json_inline_error(data)
}

fn is_terminal_sse(data: &str) -> bool {
    let trimmed = data.trim();
    if trimmed == "[DONE]" {
        return true;
    }
    let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
        return false;
    };
    if obj
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        .is_some_and(|r| !r.is_empty())
    {
        return true;
    }
    matches!(
        obj.get("type").and_then(Value::as_str),
        Some("response.completed" | "message_stop")
    )
}

fn fail_inline_error(lease: AccountLease, err_raw: String) -> StreamReject {
    let st = if is_exhausted_error(0, &err_raw) {
        402
    } else {
        502
    };
    Box::new((st, err_raw, lease))
}

fn mark_inline_error(lease: &mut Option<AccountLease>, err_raw: &str, now_ms: u64) {
    if let Some(l) = lease.take() {
        let exhausted = is_exhausted_error(0, err_raw);
        let st = if exhausted { 402 } else { 502 };
        l.finish_fail(st, exhausted, 0, now_ms);
    }
}

pub type StreamReject = Box<(u16, String, AccountLease)>;

/// Inspects the start of a WorkBuddy response, rejecting inline errors so the caller
/// can rotate accounts, and returning a live OpenAI chat SSE `Body` holding `lease`.
pub async fn inspect_and_stream(
    response: reqwest::Response,
    lease: AccountLease,
    now_ms: u64,
) -> Result<Body, StreamReject> {
    let ct = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.contains("text/event-stream") {
        let text = response.text().await.unwrap_or_default();
        if ct.contains("text/html") {
            return Err(Box::new((502, text, lease)));
        }
        let body = if text.trim_start().starts_with("data:") {
            if let Some(err_raw) = json_inline_error(&sse_data(&text)) {
                return Err(fail_inline_error(lease, err_raw));
            }
            text
        } else {
            if let Some(err_raw) = json_inline_error(&text) {
                return Err(fail_inline_error(lease, err_raw));
            }
            match super::native_reply::json_as_stream(&text) {
                Ok(sse) => sse,
                Err(e) => return Err(Box::new((502, e, lease))),
            }
        };
        lease.finish_ok(now_ms);
        return Ok(Body::from(body));
    }

    let mut stream = response.bytes_stream();
    let mut raw_buf = Vec::<u8>::new();
    let mut initial_out = Vec::<u8>::new();
    let mut decided = false;
    let mut saw_terminal = false;

    while !decided && raw_buf.len() < MAX_FIRST_EVENT_BYTES {
        let next = stream.next().await;
        let eof = match next {
            Some(Ok(chunk)) => {
                raw_buf.extend_from_slice(&chunk);
                false
            }
            Some(Err(e)) => {
                return Err(Box::new((
                    502,
                    format!("WorkBuddy stream error: {}", e.without_url()),
                    lease,
                )));
            }
            None => true,
        };
        while let Some((idx, sep)) = find_sse_boundary_bytes(&raw_buf) {
            let frame_bytes = raw_buf[..idx].to_vec();
            raw_buf.drain(..idx + sep);
            let block = String::from_utf8_lossy(&frame_bytes);
            let data = sse_data(&block);
            if data.trim().is_empty() {
                continue;
            }
            if let Some(err_raw) = extract_inline_error(&data) {
                return Err(fail_inline_error(lease, err_raw));
            }
            if is_terminal_sse(&data) {
                saw_terminal = true;
            }
            initial_out.extend_from_slice(&frame_bytes);
            initial_out.extend_from_slice(b"\n\n");
            decided = true;
            break;
        }
        if eof && !decided {
            if !raw_buf.is_empty() {
                let block = String::from_utf8_lossy(&raw_buf);
                let data = sse_data(&block);
                if let Some(err_raw) = extract_inline_error(&data) {
                    return Err(fail_inline_error(lease, err_raw));
                }
                if is_terminal_sse(&data) {
                    saw_terminal = true;
                }
                initial_out.extend_from_slice(&raw_buf);
            }
            if initial_out.is_empty() || !saw_terminal {
                return Err(Box::new((
                    502,
                    "WorkBuddy stream ended without a terminal event".to_owned(),
                    lease,
                )));
            }
            lease.finish_ok(now_ms);
            return Ok(Body::from(initial_out));
        }
    }

    struct RelayState<S> {
        stream: S,
        raw_buf: Vec<u8>,
        pending: Vec<u8>,
        lease: Option<AccountLease>,
        now_ms: u64,
        done: bool,
        saw_terminal: bool,
    }
    impl<S> Drop for RelayState<S> {
        fn drop(&mut self) {
            if let Some(l) = self.lease.take()
                && self.done
            {
                if self.saw_terminal {
                    l.finish_ok(self.now_ms);
                } else {
                    l.finish_fail(502, false, 0, self.now_ms);
                }
            }
            // When !self.done, consumer cancelled mid-stream: dropping `lease`
            // runs AccountLease::drop -> pool.release() without penalizing fail_count.
        }
    }
    let state = RelayState {
        stream,
        raw_buf,
        pending: initial_out,
        lease: Some(lease),
        now_ms,
        done: false,
        saw_terminal,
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
            if let Some((idx, sep)) = find_sse_boundary_bytes(&st.raw_buf) {
                let mut frame_bytes = st.raw_buf[..idx].to_vec();
                st.raw_buf.drain(..idx + sep);
                let block = String::from_utf8_lossy(&frame_bytes);
                let data = sse_data(&block);
                if let Some(err_raw) = extract_inline_error(&data) {
                    mark_inline_error(&mut st.lease, &err_raw, st.now_ms);
                } else if is_terminal_sse(&data) {
                    st.saw_terminal = true;
                }
                frame_bytes.extend_from_slice(b"\n\n");
                return Some((Ok(Bytes::from(frame_bytes)), st));
            }
            if st.raw_buf.len() > MAX_MID_EVENT_BYTES {
                let cut = utf8_safe_prefix_len(&st.raw_buf);
                if cut > 0 {
                    let tail = st.raw_buf.split_off(cut);
                    let chunk = std::mem::replace(&mut st.raw_buf, tail);
                    return Some((Ok(Bytes::from(chunk)), st));
                }
            }
            match st.stream.next().await {
                Some(Ok(chunk)) => st.raw_buf.extend_from_slice(&chunk),
                Some(Err(e)) => {
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        l.finish_fail(502, false, 0, st.now_ms);
                    }
                    let err = json!({ "error": { "message": e.without_url().to_string() } });
                    return Some((Ok(Bytes::from(format!("data: {err}\n\n"))), st));
                }
                None => {
                    if !st.raw_buf.is_empty() {
                        let tail = std::mem::take(&mut st.raw_buf);
                        let block = String::from_utf8_lossy(&tail);
                        let data = sse_data(&block);
                        if let Some(err_raw) = extract_inline_error(&data) {
                            mark_inline_error(&mut st.lease, &err_raw, st.now_ms);
                        } else if is_terminal_sse(&data) {
                            st.saw_terminal = true;
                        }
                        return Some((Ok(Bytes::from(tail)), st));
                    }
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        if st.saw_terminal {
                            l.finish_ok(st.now_ms);
                        } else {
                            l.finish_fail(502, false, 0, st.now_ms);
                        }
                    }
                    return None;
                }
            }
        }
    });
    Ok(Body::from_stream(out_stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pool_coordinator::{PoolAccount, PoolConfig, PoolCoordinator};
    use axum::{Router, routing::get};
    use tokio::net::TcpListener;

    fn test_pool() -> PoolCoordinator {
        let pool = PoolCoordinator::new(PoolConfig {
            cooldown_ms: 10_000,
            ..PoolConfig::default()
        });
        pool.upsert(PoolAccount {
            id: "wb1".into(),
            access_token: "tok".into(),
            refresh_token: None,
            expires_at_ms: None,
            credits: Some(10.0),
            paused: false,
            disabled: false,
            exceeded: false,
            cooldown_until_ms: 0,
            last_used_ms: 0,
            in_flight: 0,
            fail_count: 0,
        });
        pool
    }

    async fn serve_chunks(chunks: Vec<Vec<u8>>) -> reqwest::Response {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/sse",
            get(move || {
                let chunks = chunks.clone();
                async move {
                    let s = futures_util::stream::iter(
                        chunks
                            .into_iter()
                            .map(|c| Ok::<_, std::io::Error>(Bytes::from(c))),
                    );
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from_stream(s),
                    )
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        reqwest::get(format!("http://{addr}/sse")).await.unwrap()
    }

    #[test]
    fn credit_exhaustion_classification() {
        assert!(is_exhausted_error(402, ""));
        assert!(is_exhausted_error(400, r#"{"code":"TM.00001050"}"#));
        assert!(is_exhausted_error(200, "insufficient_credit"));
        assert!(!is_exhausted_error(429, r#"{"code":"TM.00001041"}"#));
        assert!(!is_exhausted_error(429, "rate limited"));
        assert!(!is_exhausted_error(400, "bad request"));
    }

    #[test]
    fn inline_error_detects_string_codes_only_when_nonzero() {
        assert!(json_inline_error(r#"{"code":"TM.00001050","msg":"no credit"}"#).is_some());
        assert!(json_inline_error(r#"{"code":"TM.00001041","msg":"busy"}"#).is_some());
        assert!(json_inline_error(r#"{"code":4001}"#).is_some());
        assert!(json_inline_error(r#"{"code":"0"}"#).is_none());
        assert!(json_inline_error(r#"{"code":"ok"}"#).is_none());
        assert!(json_inline_error(r#"{"code":"SUCCESS"}"#).is_none());
        assert!(json_inline_error(r#"{"code":0}"#).is_none());
    }

    #[tokio::test]
    async fn first_event_string_code_rejects_with_expected_status() {
        let pool = test_pool();
        let lease = pool.acquire(None, &[], 1000).unwrap();
        let resp = serve_chunks(vec![b"data: {\"code\":\"TM.00001050\"}\n\n".to_vec()]).await;
        let (st, _, lease) = *inspect_and_stream(resp, lease, 1000).await.unwrap_err();
        assert_eq!(st, 402);
        drop(lease);

        let lease = pool.acquire(None, &[], 1000).unwrap();
        let resp = serve_chunks(vec![b"data: {\"code\":\"TM.00001041\"}\n\n".to_vec()]).await;
        let (st, _, _) = *inspect_and_stream(resp, lease, 1000).await.unwrap_err();
        assert_eq!(st, 502);
    }

    #[tokio::test]
    async fn preserves_split_persian_utf8_across_chunks() {
        let pool = test_pool();
        let lease = pool.acquire(None, &[], 1000).unwrap();
        let full = "data: {\"choices\":[{\"delta\":{\"content\":\"سلام دنیا\"}}]}\n\ndata: [DONE]\n\n"
            .as_bytes()
            .to_vec();
        let split_at = full
            .windows("سلام".len())
            .position(|w| w == "سلام".as_bytes())
            .unwrap()
            + 1;
        let resp = serve_chunks(vec![full[..split_at].to_vec(), full[split_at..].to_vec()]).await;
        let body = inspect_and_stream(resp, lease, 1000)
            .await
            .ok()
            .expect("expected valid SSE body");
        let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.contains("سلام دنیا"), "got: {text}");
        assert!(!text.contains('\u{FFFD}'));
        assert_eq!(pool.test_account("wb1").unwrap().fail_count, 0);
    }

    #[tokio::test]
    async fn detects_split_mid_stream_error_frame() {
        let pool = test_pool();
        let lease = pool.acquire(None, &[], 1000).unwrap();
        let resp = serve_chunks(vec![
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n".to_vec(),
            b"data: {\"code\":\"TM.0000".to_vec(),
            b"1041\"}\n\n".to_vec(),
        ])
        .await;
        let body = inspect_and_stream(resp, lease, 1000)
            .await
            .ok()
            .expect("expected valid initial SSE body");
        let _ = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        assert_eq!(pool.test_account("wb1").unwrap().fail_count, 1);
    }

    #[tokio::test]
    async fn abrupt_eof_without_terminal_event_marks_failure() {
        let pool = test_pool();
        let lease = pool.acquire(None, &[], 1000).unwrap();
        let resp = serve_chunks(vec![
            b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_vec(),
        ])
        .await;
        let body = inspect_and_stream(resp, lease, 1000)
            .await
            .ok()
            .expect("expected valid initial SSE body");
        let _ = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
        assert_eq!(pool.test_account("wb1").unwrap().fail_count, 1);
    }

    #[tokio::test]
    async fn consumer_cancel_releases_without_penalizing_account() {
        let pool = test_pool();
        let lease = pool.acquire(None, &[], 1000).unwrap();
        let resp = serve_chunks(vec![
            b"data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n".to_vec(),
            b"data: {\"choices\":[{\"delta\":{\"content\":\"second\"}}]}\n\n".to_vec(),
        ])
        .await;
        let body = inspect_and_stream(resp, lease, 1000)
            .await
            .ok()
            .expect("expected valid initial SSE body");
        assert_eq!(pool.in_flight_for("wb1"), 1);
        drop(body);
        let acct = pool.test_account("wb1").unwrap();
        assert_eq!(acct.in_flight, 0);
        assert_eq!(acct.fail_count, 0);
        assert_eq!(acct.cooldown_until_ms, 0);
    }

    #[test]
    fn region_prefix_split_and_site_mapping() {
        assert_eq!(split_region_model("cn:glm-5"), (Some("cn"), "glm-5"));
        assert_eq!(split_region_model("global:glm-5"), (Some("global"), "glm-5"));
        assert_eq!(split_region_model("glm-5"), (None, "glm-5"));
        assert_eq!(account_region("cn"), "cn");
        assert_eq!(account_region("intl"), "global");
    }
}