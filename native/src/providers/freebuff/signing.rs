//! Pure Freebuff Ed25519 device signing payload, error, and registration policy.
//! Never receives or returns private keys, tokens, or raw credentials.
use regex::Regex;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

const REGISTER_RETRY_MS: u64 = 5 * 60_000;
const REGISTER_UNSUPPORTED_RETRY_MS: u64 = 60 * 60_000;

static DEVICE_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)device[_-]?key").expect("valid regex"));
static UNKNOWN_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)unknown|not[_-]?found|invalid|unregistered").expect("valid regex")
});

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    SignaturePayload {
        method: String,
        path: String,
        timestamp_ms: i64,
        body_sha256: String,
        fetch_id: Option<String>,
    },
    UnknownKeyError {
        code: Option<String>,
    },
    RegisterRetryMs {
        status: u16,
    },
    RecordShape {
        version_ok: bool,
        has_public_key: bool,
        has_private_key: bool,
        registrations: Value,
    },
    BodySha256Hex {
        text: String,
    },
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(super) fn run(req: Request) -> Value {
    match req {
        Request::SignaturePayload {
            method,
            path,
            timestamp_ms,
            body_sha256,
            fetch_id,
        } => {
            let payload = format!(
                "freebuff-device-v1\n{}\n{path}\n{timestamp_ms}\n{body_sha256}\n{}",
                method.to_uppercase(),
                fetch_id.unwrap_or_default()
            );
            json!({ "payload": payload })
        }
        Request::UnknownKeyError { code } => {
            let unknown = code.as_deref().is_some_and(|c| {
                !c.is_empty() && DEVICE_KEY_RE.is_match(c) && UNKNOWN_KEY_RE.is_match(c)
            });
            json!({ "unknown": unknown })
        }
        Request::RegisterRetryMs { status } => {
            let retry_ms = if status == 404 || status == 405 {
                REGISTER_UNSUPPORTED_RETRY_MS
            } else {
                REGISTER_RETRY_MS
            };
            json!({ "retry_ms": retry_ms })
        }
        Request::RecordShape {
            version_ok,
            has_public_key,
            has_private_key,
            registrations,
        } => {
            if !version_ok || !has_public_key || !has_private_key {
                return json!({ "valid": false, "registrations": {} });
            }
            let mut clean = Map::new();
            if let Some(obj) = registrations.as_object() {
                for (scope, val) in obj {
                    if let Some(s) = val.as_str()
                        && !s.is_empty()
                    {
                        clean.insert(scope.clone(), Value::String(s.to_owned()));
                    }
                }
            }
            json!({ "valid": true, "registrations": clean })
        }
        Request::BodySha256Hex { text } => {
            let sum = digest(&SHA256, text.as_bytes());
            json!({ "sha256": hex_lower(sum.as_ref()) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_payload_classifies_errors_and_hashes_body() {
        let p = run(Request::SignaturePayload {
            method: "post".to_owned(),
            path: "/api/v1/chat/completions".to_owned(),
            timestamp_ms: 1700000000000,
            body_sha256: "abc".to_owned(),
            fetch_id: Some("f1".to_owned()),
        });
        assert_eq!(
            p["payload"],
            "freebuff-device-v1\nPOST\n/api/v1/chat/completions\n1700000000000\nabc\nf1"
        );
        assert_eq!(
            run(Request::UnknownKeyError {
                code: Some("device_key_unregistered".to_owned())
            })["unknown"],
            true
        );
        assert_eq!(
            run(Request::UnknownKeyError {
                code: Some("rate_limited".to_owned())
            })["unknown"],
            false
        );
        assert_eq!(
            run(Request::RegisterRetryMs { status: 404 })["retry_ms"],
            REGISTER_UNSUPPORTED_RETRY_MS
        );
        assert_eq!(
            run(Request::RegisterRetryMs { status: 500 })["retry_ms"],
            REGISTER_RETRY_MS
        );
        let h = run(Request::BodySha256Hex {
            text: String::new(),
        });
        assert_eq!(
            h["sha256"],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
