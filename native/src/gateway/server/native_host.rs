use axum::{
    extract::Request,
    http::{header, uri::Authority},
};
use std::path::Path;
fn hostname(raw: &str) -> Option<String> {
    let a = raw.parse::<Authority>().ok()?;
    if raw.contains('@')
        || a.host().is_empty()
        || raw.len() != a.host().len() && a.port_u16().is_none()
    {
        return None;
    }
    Some(a.host().trim_matches(['[', ']']).to_ascii_lowercase())
}
fn matches(host: &str, permitted: &str) -> bool {
    let v = permitted.trim();
    !v.is_empty()
        && (v == "*" || v.eq_ignore_ascii_case(host) || hostname(v).as_deref() == Some(host))
}
pub(super) fn allowed(req: &Request, root: &Path) -> bool {
    let mut values = req.headers().get_all(header::HOST).iter();
    let authority = req.uri().authority().map(|a| a.as_str());
    let raw = match values.next() {
        Some(h) => h.to_str().ok(),
        None => authority,
    };
    let Some(raw) = raw else { return false };
    if values.next().is_some() || authority.is_some_and(|v| !v.eq_ignore_ascii_case(raw)) {
        return false;
    }
    let Some(host) = hostname(raw) else {
        return false;
    };
    if matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") {
        return true;
    }
    if std::env::var("POLYGATE_ALLOWED_HOSTS")
        .unwrap_or_default()
        .split(',')
        .any(|v| matches(&host, v))
    {
        return true;
    }
    let Some(s) = crate::storage::load_settings(root) else {
        return false;
    };
    let https = &s["https"];
    https["mode"].as_str().is_some_and(|v| v != "off")
        && ["domain", "ip"]
            .iter()
            .filter_map(|k| https[*k].as_str())
            .any(|v| v != "*" && matches(&host, v))
}
#[test]
fn validate_authorities() {
    assert!(matches("2001:db8::1","2001:db8::1"));
    assert!(matches("2001:db8::1","[2001:db8::1]:4317"));
    assert!(!matches("attacker.example","2001:db8::1"));
    assert_eq!(hostname("[::1]:8000").as_deref(), Some("::1"));
    assert_eq!(hostname("LOCALHOST:9000").as_deref(), Some("localhost"));
    for v in ["localhost:bad", "localhost@evil.test", "localhost:999999"] {
        assert_eq!(hostname(v), None)
    }
    assert!(!matches("example.com.evil.test", "example.com"));
    assert!(matches("example.com", "Example.com:443"));
}
