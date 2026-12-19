//! Project account reports without receiving the identity or authorization response.
use serde_json::{Value, json};

const PLAN: &[&str] = &[
    "name",
    "pid",
    "type",
    "status",
    "expires_at",
    "start_at",
    "end_at",
    "renew_at",
    "billing_cycle",
    "auto_renew",
    "tier",
];
const BALANCE: &[&str] = &[
    "balance",
    "available",
    "remaining",
    "credits",
    "total",
    "used",
];

fn quota(req: &Value) -> Value {
    let q = &req["quota"];
    let exhausted = q["exceeded"] == true;
    let current = if !q["remaining"].is_null() {
        q["remaining"].as_f64()
    } else if !q["available"].is_null() {
        q["available"].as_f64()
    } else {
        exhausted.then_some(0.0)
    };
    let Some(credits) = current else {
        return json!({"error":"missing"});
    };
    let delta = req["previous"]
        .as_f64()
        .filter(|old| *old != credits)
        .map(|old| credits - old);
    if delta.is_some_and(|d| !d.is_finite()) {
        return json!({"error":"missing"});
    }
    let mut subscription = json!({});
    for &key in PLAN {
        let v = &req["plan"][key];
        if v.is_boolean() || v.is_number() || v.is_string() {
            subscription[key] = v.clone();
        }
    }
    let name = subscription["name"]
        .as_str()
        .unwrap_or("")
        .trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    json!({"plan":name,"subscription":subscription,"credits":credits,"total":q["total"].as_f64(),
        "delta":delta,"exceeded":exhausted||credits<=0.0})
}

fn balance(data: &Value) -> Value {
    let mut result = json!({});
    for &key in BALANCE {
        if data[key].is_number() {
            result[key] = data[key].clone();
        }
    }
    json!({"balance":result})
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let req: Value = serde_json::from_slice(input).ok()?;
    let result = match req["op"].as_str()? {
        "quota" => quota(&req),
        "balance" => balance(&req["fields"]),
        _ => return None,
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller retains disjoint readable input and writable output buffers during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_qwenwork_quota_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    cap: u64,
) -> i32 {
    // SAFETY: the caller guarantees valid extents and disjoint buffers.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, cap) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_missing_invalid_and_exhausted() {
        for value in [
            json!({}),
            json!({"remaining":"invalid","available":15,"exceeded":true}),
        ] {
            assert_eq!(quota(&json!({"quota":value}))["error"], "missing");
        }
        let report = quota(
            &json!({"quota":{"exceeded":true},"previous":12,"plan":{"name":" Pro ","secret":"x"}}),
        );
        assert_eq!(report["credits"], 0.0);
        assert_eq!(report["delta"], -12.0);
        assert_eq!(report["plan"], "Pro");
        assert_eq!(report["subscription"], json!({"name":" Pro "}));
    }

    #[test]
    fn limits_fields_and_uses_remaining_first() {
        let result =
            quota(&json!({"quota":{"remaining":3,"available":5,"total":"7"},"previous":3}));
        assert_eq!(result["credits"], 3.0);
        assert!(result["delta"].is_null() && result["total"].is_null());
        assert_eq!(
            balance(&json!({"used":0,"total":"4","id":9})),
            json!({"balance":{"used":0}})
        );
    }
}
