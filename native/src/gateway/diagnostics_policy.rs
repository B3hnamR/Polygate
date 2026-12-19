//! Diagnostics header redaction classification and Cloudflare trace parsing.
//! Never stores or returns credential values.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

static PLAIN_REQ: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:user-agent|x-opencode-client|content-type|accept|accept-encoding|connection)$",
    )
    .expect("valid regex")
});
static IDENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)session|project|request|affinity|trace|b3|device|machine|install|user-id")
        .expect("valid regex")
});
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:authorization|cookie|x-api-key|api-key|proxy-authorization|x-relay-key)$")
        .expect("valid regex")
});
static PLAIN_RESP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:retry-after|x-ratelimit-.*|ratelimit-.*|cf-ray|cf-cache-status|server|date|content-type|x-request-id|via|x-opencode-.*|x-usage-.*|x-billing-.*)$")
        .expect("valid regex")
});

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::enum_variant_names)]
enum Request {
    RequestHeaderKind { name: String },
    ResponseHeaderPlain { name: String },
    ParseTrace { text: String },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::RequestHeaderKind { name } => {
            let kind = if SECRET.is_match(&name) {
                "secret"
            } else if PLAIN_REQ.is_match(&name) {
                "plain"
            } else if IDENTITY.is_match(&name) {
                "identity"
            } else {
                "other"
            };
            json!({ "kind": kind })
        }
        Request::ResponseHeaderPlain { name } => {
            json!({ "plain": PLAIN_RESP.is_match(&name) })
        }
        Request::ParseTrace { text } => {
            let mut info = Map::new();
            for line in text.split('\n') {
                let mut parts = line.splitn(2, '=');
                let Some(k) = parts.next() else {
                    continue;
                };
                if matches!(
                    k,
                    "ip" | "colo" | "loc" | "warp" | "gateway" | "http" | "tls"
                ) {
                    if let Some(v) = parts.next() {
                        info.insert(k.to_owned(), Value::String(v.to_owned()));
                    } else {
                        info.insert(k.to_owned(), Value::Null);
                    }
                }
            }
            json!({ "info": info })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_diagnostics_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn classifies_headers_and_parses_trace() {
        assert_eq!(
            eval(json!({"op":"request_header_kind","name":"Authorization"}))["kind"],
            "secret"
        );
        assert_eq!(
            eval(json!({"op":"request_header_kind","name":"x-session-id"}))["kind"],
            "identity"
        );
        assert_eq!(
            eval(json!({"op":"request_header_kind","name":"user-agent"}))["kind"],
            "plain"
        );
        assert_eq!(
            eval(json!({"op":"response_header_plain","name":"cf-ray"}))["plain"],
            true
        );
        let trace = eval(json!({"op":"parse_trace","text":"ip=1.2.3.4\ncolo=FRA\nsecret=drop\n"}));
        assert_eq!(trace["info"]["ip"], "1.2.3.4");
        assert_eq!(trace["info"]["colo"], "FRA");
        assert!(trace["info"].get("secret").is_none());
    }
}
