//! Pure Z.ai / QwenWork mail domain, inbox URL and Cloudflare routing-rule policy.
use regex::Regex;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;
use url::Url;

static DOMAIN_BODY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:[a-z]{2,63}|xn--[a-z0-9-]{1,59})$")
        .expect("valid regex")
});

fn normalize_domain(raw: &str) -> String {
    raw.trim().to_lowercase().trim_start_matches('@').to_owned()
}

fn valid_domain(domain: &str) -> bool {
    let len = domain.encode_utf16().count();
    (4..=253).contains(&len) && DOMAIN_BODY_RE.is_match(domain)
}

fn normalize_inbox_url(raw: &str) -> Value {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() {
        return json!({ "ok": true, "url": "" });
    }
    let Ok(parsed) = Url::parse(u) else {
        return json!({ "ok": false, "error": "Invalid Worker inbox URL" });
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return json!({
            "ok": false,
            "error": "Use the exact production /inbox URL without query parameters",
        });
    }
    if !matches!(parsed.path(), "" | "/" | "/inbox" | "/inbox/") {
        return json!({
            "ok": false,
            "error": "Use the exact production /inbox URL without query parameters",
        });
    }
    let origin = parsed.origin().ascii_serialization();
    json!({ "ok": true, "url": format!("{origin}/inbox") })
}

fn is_custom_inbox_url(raw: &str) -> bool {
    let res = normalize_inbox_url(raw);
    if res["ok"] != true {
        return false;
    }
    let Some(norm) = res["url"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(parsed) = Url::parse(norm) else {
        return false;
    };
    parsed
        .host_str()
        .is_some_and(|h| !h.to_ascii_lowercase().ends_with(".workers.dev"))
}

fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_str_field(obj: Option<&serde_json::Map<String, Value>>, key: &str) -> String {
    match obj.and_then(|o| o.get(key)) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "true" } else { "false" }.to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn rule_semantics(rule: &Value) -> Value {
    let obj = rule.as_object();
    let enabled = obj.and_then(|o| o.get("enabled")).is_some_and(js_truthy);
    let actions: Vec<Value> = obj
        .and_then(|o| o.get("actions"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|a| {
                    let ao = a.as_object();
                    let value = ao
                        .and_then(|m| m.get("value"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    json!({ "type": js_str_field(ao, "type"), "value": value })
                })
                .collect()
        })
        .unwrap_or_default();
    let matchers: Vec<Value> = obj
        .and_then(|o| o.get("matchers"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|m| {
                    let mo = m.as_object();
                    json!({
                        "type": js_str_field(mo, "type"),
                        "field": js_str_field(mo, "field"),
                        "value": js_str_field(mo, "value"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "enabled": enabled, "actions": actions, "matchers": matchers })
}

fn is_disposable_rule(rule: &Value, expected: &Value) -> bool {
    if rule.is_null() {
        return true;
    }
    if let Some(obj) = rule.as_object()
        && obj.is_empty()
    {
        return true;
    }
    let sem = rule_semantics(rule);
    if serde_json::to_string(&sem).ok() == serde_json::to_string(expected).ok() {
        return true;
    }
    let actions = sem["actions"].as_array();
    sem["enabled"] == false
        && actions.is_some_and(|a| {
            a.len() == 1
                && a[0]["type"] == "drop"
                && a[0]["value"].as_array().is_some_and(Vec::is_empty)
        })
}

fn rule_fingerprint(zone_id: &str, domain: &str, worker: &str, rule: &Value) -> String {
    let payload_rule = if rule.is_null() {
        json!({})
    } else {
        rule.clone()
    };
    let serialized =
        serde_json::to_vec(&json!([zone_id, domain, worker, payload_rule])).unwrap_or_default();
    let hash = digest(&SHA256, &serialized);
    let mut hex = String::with_capacity(64);
    for b in hash.as_ref() {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    NormalizeDomain {
        raw: String,
    },
    ValidDomain {
        domain: String,
    },
    NormalizeInboxUrl {
        raw: String,
    },
    IsCustomInboxUrl {
        raw: String,
    },
    RuleSemantics {
        rule: Value,
    },
    IsDisposableRule {
        rule: Value,
        expected: Value,
    },
    RuleFingerprint {
        zone_id: String,
        domain: String,
        worker: String,
        rule: Value,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::NormalizeDomain { raw } => json!({ "domain": normalize_domain(&raw) }),
        Request::ValidDomain { domain } => json!({ "valid": valid_domain(&domain) }),
        Request::NormalizeInboxUrl { raw } => normalize_inbox_url(&raw),
        Request::IsCustomInboxUrl { raw } => json!({ "custom": is_custom_inbox_url(&raw) }),
        Request::RuleSemantics { rule } => rule_semantics(&rule),
        Request::IsDisposableRule { rule, expected } => {
            json!({ "disposable": is_disposable_rule(&rule, &expected) })
        }
        Request::RuleFingerprint {
            zone_id,
            domain,
            worker,
            rule,
        } => json!({ "fingerprint": rule_fingerprint(&zone_id, &domain, &worker, &rule) }),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_zai_mail_policy_v1(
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

    #[test]
    fn validates_domains_inbox_urls_and_rules() {
        assert_eq!(normalize_domain("  @@Example.COM "), "example.com");
        assert!(valid_domain("mail.example.com"));
        assert!(!valid_domain("a.b"));
        assert_eq!(
            normalize_inbox_url("https://w.example.workers.dev/"),
            json!({ "ok": true, "url": "https://w.example.workers.dev/inbox" })
        );
        assert_eq!(
            normalize_inbox_url("https://w.example.workers.dev/inbox?x=1")["ok"],
            false
        );
        assert!(!is_custom_inbox_url("https://w.example.workers.dev/inbox"));
        assert!(is_custom_inbox_url("https://mail.example.com/inbox"));
        assert!(is_disposable_rule(&json!({}), &json!({})));
        assert!(is_disposable_rule(
            &json!({ "enabled": false, "actions": [{ "type": "drop", "value": [] }], "matchers": [] }),
            &json!({ "enabled": true, "actions": [], "matchers": [] })
        ));
        assert_eq!(rule_fingerprint("z", "d.com", "w", &json!({})).len(), 64);
    }
}
