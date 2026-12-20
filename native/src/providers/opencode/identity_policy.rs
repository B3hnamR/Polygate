//! Pure OpenCode Free identity version selection, catalog trust/pricing, and IP-abuse detection.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

static SEMVER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+$").expect("valid regex"));
static TITLE_VER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<title>v?([0-9]+\.[0-9]+\.[0-9]+)</title>").expect("valid regex")
});
static VER_FLOOR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([0-9]+\.[0-9]+\.[0-9]+)\s+or newer").expect("valid regex"));
static MAJOR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+$").expect("valid regex"));
static TRUSTED_CATALOG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^https://([a-z0-9-]+\.)*opencode\.ai(/|$)").expect("valid regex")
});

fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let mut parts = v.split('.');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let c = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

fn stable_stringify(val: &Value) -> String {
    match val {
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(stable_stringify).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let inner: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let ks = serde_json::to_string(k).unwrap_or_default();
                    format!("{ks}:{}", stable_stringify(&map[k]))
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Number(n) => crate::opencode_js::number(n.as_f64().expect("JSON number")),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned()),
    }
}

fn sort_versions(list: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in list {
        let Some(v) = item.as_str() else { continue };
        if !SEMVER_RE.is_match(v) || !seen.insert(v.to_owned()) {
            continue;
        }
        out.push(v.to_owned());
    }
    out.sort_by(|a, b| {
        let pa = parse_semver(a).unwrap_or((0, 0, 0));
        let pb = parse_semver(b).unwrap_or((0, 0, 0));
        pb.cmp(&pa)
    });
    out
}

fn parse_versions(text: &str) -> Vec<String> {
    let found: Vec<Value> = TITLE_VER_RE
        .captures_iter(text)
        .map(|c| Value::String(c[1].to_owned()))
        .collect();
    sort_versions(&found)
}

fn select_version(versions: &[String], pinned_major: Option<&str>) -> Option<String> {
    if versions.is_empty() {
        return None;
    }
    if let Some(pinned) = pinned_major
        && MAJOR_RE.is_match(pinned)
    {
        return versions
            .iter()
            .find(|v| v.split('.').next() == Some(pinned))
            .cloned();
    }
    Some(versions[0].clone())
}

fn compare_versions(a: &str, b: &str) -> i64 {
    let (a1, a2, a3) = parse_semver(a).unwrap_or((0, 0, 0));
    let (b1, b2, b3) = parse_semver(b).unwrap_or((0, 0, 0));
    if a1 != b1 {
        a1 as i64 - b1 as i64
    } else if a2 != b2 {
        a2 as i64 - b2 as i64
    } else {
        a3 as i64 - b3 as i64
    }
}

fn parse_version_floor(message: &str) -> Option<String> {
    VER_FLOOR_RE.captures(message).map(|c| c[1].to_owned())
}

fn is_trusted_catalog_base_url(url: &str) -> bool {
    TRUSTED_CATALOG_RE.is_match(url)
}

fn is_valid_price(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().is_some_and(|x| x.is_finite() && x >= 0.0),
        Value::String(s) => {
            crate::opencode_js::numeric_string(s).is_some_and(|x| x.is_finite() && x >= 0.0)
        }
        _ => false,
    }
}

fn is_ip_abuse_rejection(status: u16, err_msg: &str) -> bool {
    if status != 403 {
        return false;
    }
    let m = err_msg.to_lowercase();
    m.contains("abusive traffic") || m.contains("abuse traffic") || m.contains("abuse of traffic")
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    StableStringify {
        value: Value,
    },
    SortVersions {
        list: Vec<Value>,
    },
    ParseVersions {
        text: String,
    },
    SelectVersion {
        versions: Vec<String>,
        pinned_major: Option<String>,
    },
    CompareVersions {
        a: String,
        b: String,
    },
    ParseVersionFloor {
        message: String,
    },
    IsTrustedCatalogBaseUrl {
        url: String,
    },
    IsValidPrice {
        value: Value,
    },
    IsIpAbuseRejection {
        status: u16,
        err_msg: String,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::StableStringify { value } => json!({ "text": stable_stringify(&value) }),
        Request::SortVersions { list } => json!({ "versions": sort_versions(&list) }),
        Request::ParseVersions { text } => json!({ "versions": parse_versions(&text) }),
        Request::SelectVersion {
            versions,
            pinned_major,
        } => json!({ "version": select_version(&versions, pinned_major.as_deref()) }),
        Request::CompareVersions { a, b } => json!({ "cmp": compare_versions(&a, &b) }),
        Request::ParseVersionFloor { message } => {
            json!({ "version": parse_version_floor(&message) })
        }
        Request::IsTrustedCatalogBaseUrl { url } => {
            json!({ "trusted": is_trusted_catalog_base_url(&url) })
        }
        Request::IsValidPrice { value } => json!({ "valid": is_valid_price(&value) }),
        Request::IsIpAbuseRejection { status, err_msg } => {
            json!({ "matched": is_ip_abuse_rejection(status, &err_msg) })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_opencode_identity_policy_v1(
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
    fn handles_versions_trust_pricing_and_abuse() {
        assert_eq!(
            stable_stringify(&json!({ "b": 2, "a": 1 })),
            "{\"a\":1,\"b\":2}"
        );
        assert_eq!(
            parse_versions("<title>v1.9.0</title><title>v2.1.3</title><title>v2.1.3</title>"),
            vec!["2.1.3", "1.9.0"]
        );
        assert_eq!(
            select_version(&["2.1.3".to_owned(), "1.9.0".to_owned()], Some("1")),
            Some("1.9.0".to_owned())
        );
        assert!(compare_versions("2.1.0", "2.0.9") > 0);
        assert_eq!(
            parse_version_floor("OpenCode 2.6.0 or newer is required"),
            Some("2.6.0".to_owned())
        );
        assert!(is_trusted_catalog_base_url("https://api.opencode.ai/v1"));
        assert!(!is_trusted_catalog_base_url("https://evilopencode.ai/v1"));
        assert!(is_valid_price(&json!("0")));
        assert!(!is_valid_price(&json!(-1)));
        assert!(is_ip_abuse_rejection(403, "Abusive traffic detected"));
        assert!(!is_ip_abuse_rejection(429, "Abusive traffic detected"));
    }
}
