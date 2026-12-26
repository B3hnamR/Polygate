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

fn json_inline_error(text: &str) -> Option<String> {
    let obj: Value = serde_json::from_str(text.trim()).ok()?;
    let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if ev_type == "error"
        || obj
            .get("error")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
        || obj
            .get("code")
            .and_then(Value::as_i64)
            .is_some_and(|c| c != 0)
    {
        return Some(text.to_owned());
    }
    None
}

fn extract_inline_error(data: &str) -> Option<String> {
    json_inline_error(data)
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
                let st = if is_exhausted_error(0, &err_raw) {
                    402
                } else {
                    502
                };
                return Err(Box::new((st, err_raw, lease)));
            }
            text
        } else {
            if let Some(err_raw) = json_inline_error(&text) {
                let st = if is_exhausted_error(0, &err_raw) {
                    402
                } else {
                    502
                };
                return Err(Box::new((st, err_raw, lease)));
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
                    format!("WorkBuddy stream error: {}", e.without_url()),
                    lease,
                )));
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
            if let Some(err_raw) = extract_inline_error(&data) {
                let st = if is_exhausted_error(0, &err_raw) {
                    402
                } else {
                    502
                };
                return Err(Box::new((st, err_raw, lease)));
            }
            initial_out.extend_from_slice(format!("{block}\n\n").as_bytes());
            decided = true;
            break;
        }
        if eof && !decided {
            if !buf.trim().is_empty() {
                let data = sse_data(&buf);
                if let Some(err_raw) = extract_inline_error(&data) {
                    let st = if is_exhausted_error(0, &err_raw) {
                        402
                    } else {
                        502
                    };
                    return Err(Box::new((st, err_raw, lease)));
                }
                initial_out.extend_from_slice(buf.as_bytes());
            }
            lease.finish_ok(now_ms);
            return Ok(Body::from(initial_out));
        }
    }

    struct RelayState<S> {
        stream: S,
        buf: String,
        pending: Vec<u8>,
        lease: Option<AccountLease>,
        now_ms: u64,
        done: bool,
    }
    impl<S> Drop for RelayState<S> {
        fn drop(&mut self) {
            if let Some(l) = self.lease.take() {
                if self.done {
                    l.finish_ok(self.now_ms);
                } else {
                    // Consumer cancelled mid-stream: release without counting a success.
                    l.finish_fail(499, false, 0, self.now_ms);
                }
            }
        }
    }
    let state = RelayState {
        stream,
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
            if !st.buf.is_empty() {
                let raw = std::mem::take(&mut st.buf);
                if extract_inline_error(&sse_data(&raw)).is_some()
                    && let Some(l) = st.lease.take()
                {
                    l.finish_fail(502, false, 0, st.now_ms);
                }
                return Some((Ok(Bytes::from(raw)), st));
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
mod tests {
    use super::*;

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
    fn region_prefix_split_and_site_mapping() {
        assert_eq!(split_region_model("cn:glm-5"), (Some("cn"), "glm-5"));
        assert_eq!(split_region_model("global:glm-5"), (Some("global"), "glm-5"));
        assert_eq!(split_region_model("glm-5"), (None, "glm-5"));
        assert_eq!(account_region("cn"), "cn");
        assert_eq!(account_region("intl"), "global");
    }
}