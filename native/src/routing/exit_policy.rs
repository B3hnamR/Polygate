//! Exit group URL/kind scope classification and virtual route ID parsing.
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ScopeOfUrl { url: String },
    ScopeOfKind { kind: Option<String> },
    SplitVirtual { id: String },
}

fn scope_of_host(host: &str) -> &'static str {
    if host == "opencode.ai" || host.ends_with(".opencode.ai") {
        "opencode"
    } else if host == "kilo.ai" || host.ends_with(".kilo.ai") {
        "kilo"
    } else if host == "zcode.z.ai" || host.ends_with(".z.ai") {
        "zai"
    } else {
        "other"
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result: Value = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ScopeOfUrl { url } => {
            let scope = Url::parse(&url)
                .ok()
                .and_then(|u| u.host_str().map(scope_of_host))
                .unwrap_or("other");
            json!({ "scope": scope })
        }
        Request::ScopeOfKind { kind } => {
            let scope = match kind.as_deref() {
                Some("free") => "opencode",
                Some("kilo") => "kilo",
                Some("zai") => "zai",
                _ => "other",
            };
            json!({ "scope": scope })
        }
        Request::SplitVirtual { id } => match id.find(':') {
            Some(idx) if idx >= 1 => {
                json!({ "group": &id[..idx], "region": &id[idx + 1..] })
            }
            _ => json!({ "group": Value::Null, "region": Value::Null }),
        },
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_exit_policy_v1(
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
    fn classifies_scopes_and_splits_virtual_ids() {
        assert_eq!(
            eval(json!({"op":"scope_of_url","url":"https://api.opencode.ai/v1/chat"}))["scope"],
            "opencode"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_url","url":"https://api.kilo.ai/api/gateway"}))["scope"],
            "kilo"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_url","url":"https://zcode.z.ai/api/v1"}))["scope"],
            "zai"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_url","url":"https://example.com"}))["scope"],
            "other"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_url","url":"not-a-url"}))["scope"],
            "other"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_kind","kind":"free"}))["scope"],
            "opencode"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_kind","kind":"kilo"}))["scope"],
            "kilo"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_kind","kind":"zai"}))["scope"],
            "zai"
        );
        assert_eq!(
            eval(json!({"op":"scope_of_kind","kind":null}))["scope"],
            "other"
        );
        let split = eval(json!({"op":"split_virtual","id":"psiphon:us-east:1"}));
        assert_eq!(split["group"], "psiphon");
        assert_eq!(split["region"], "us-east:1");
        let missing = eval(json!({"op":"split_virtual","id":":bad"}));
        assert!(missing["group"].is_null());
        assert!(missing["region"].is_null());
    }
}
