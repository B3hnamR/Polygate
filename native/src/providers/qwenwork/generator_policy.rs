//! Pure QwenWork signup generator source validation, page check, proxy parsing and link trust.
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

const VALID_SOURCES: &[&str] = &[
    "psiphon",
    "surfshark",
    "routes",
    "pool",
    "warp",
    "direct",
    "pin",
];

fn normalize_sources(source: Option<&str>, sources: Option<&[String]>) -> Value {
    let raw: Vec<&str> = match sources {
        Some(list) if !list.is_empty() => list.iter().map(String::as_str).collect(),
        _ => match source.filter(|s| !s.is_empty()) {
            Some(s) => vec![s],
            None => vec!["direct"],
        },
    };
    let mut unique = Vec::new();
    for s in raw {
        if !VALID_SOURCES.contains(&s) {
            return json!({ "ok": false, "error": "Unknown signup IP source." });
        }
        if !unique.contains(&s) {
            unique.push(s);
        }
    }
    json!({ "ok": true, "sources": unique })
}

fn page_looks_real(status: u16, content_type: &str, body: &str) -> bool {
    (200..300).contains(&status)
        && content_type.contains("html")
        && body.encode_utf16().count() >= 1500
        && body.to_ascii_lowercase().contains("qwenwork")
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn parse_playwright_proxy(raw: &str) -> Value {
    if raw.is_empty() {
        return json!({ "ok": true, "proxy": null });
    }
    let Ok(u) = Url::parse(raw) else {
        return json!({ "ok": false, "error": "Invalid proxy URL for the signup browser." });
    };
    let (Some(host), Some(port)) = (u.host_str(), u.port()) else {
        return json!({ "ok": false, "error": "Invalid proxy URL for the signup browser." });
    };
    let mut proxy = Map::new();
    proxy.insert(
        "server".to_owned(),
        Value::String(format!("{}://{host}:{port}", u.scheme())),
    );
    if !u.username().is_empty() {
        let Some(username) = percent_decode(u.username()) else {
            return json!({ "ok": false, "error": "Invalid proxy URL for the signup browser." });
        };
        proxy.insert("username".to_owned(), Value::String(username));
    }
    if let Some(password) = u.password()
        && !password.is_empty()
    {
        let Some(decoded) = percent_decode(password) else {
            return json!({ "ok": false, "error": "Invalid proxy URL for the signup browser." });
        };
        proxy.insert("password".to_owned(), Value::String(decoded));
    }
    json!({ "ok": true, "proxy": Value::Object(proxy) })
}

fn trusted_verification_link(raw: &str) -> String {
    let Ok(u) = Url::parse(raw) else {
        return String::new();
    };
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return String::new();
    }
    let Some(host) = u.host_str() else {
        return String::new();
    };
    let lower = host.to_ascii_lowercase();
    if lower == "qwenwork.ai" || lower.ends_with(".qwenwork.ai") {
        u.to_string()
    } else {
        String::new()
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    NormalizeSources {
        source: Option<String>,
        sources: Option<Vec<String>>,
    },
    PageLooksReal {
        status: u16,
        content_type: String,
        body: String,
    },
    PlaywrightProxy {
        raw: String,
    },
    TrustedVerificationLink {
        raw: String,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::NormalizeSources { source, sources } => {
            normalize_sources(source.as_deref(), sources.as_deref())
        }
        Request::PageLooksReal {
            status,
            content_type,
            body,
        } => json!({ "real": page_looks_real(status, &content_type, &body) }),
        Request::PlaywrightProxy { raw } => parse_playwright_proxy(&raw),
        Request::TrustedVerificationLink { raw } => {
            json!({ "url": trusted_verification_link(&raw) })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_qwenwork_generator_policy_v1(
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
    fn validates_sources_page_proxy_and_links() {
        assert_eq!(
            normalize_sources(None, None),
            json!({ "ok": true, "sources": ["direct"] })
        );
        assert_eq!(
            normalize_sources(
                None,
                Some(&["warp".to_owned(), "warp".to_owned(), "pool".to_owned()])
            ),
            json!({ "ok": true, "sources": ["warp", "pool"] })
        );
        assert_eq!(normalize_sources(Some("bogus"), None)["ok"], false);

        let real_body = format!("{}QwenWork", "x".repeat(1500));
        assert!(page_looks_real(200, "text/html; charset=utf-8", &real_body));
        assert!(!page_looks_real(403, "text/html", &real_body));
        assert!(!page_looks_real(200, "text/plain", &real_body));

        assert_eq!(
            parse_playwright_proxy("socks5://u%201:p%40w@127.0.0.1:1080"),
            json!({
                "ok": true,
                "proxy": { "server": "socks5://127.0.0.1:1080", "username": "u 1", "password": "p@w" }
            })
        );
        assert_eq!(parse_playwright_proxy("http://example.com")["ok"], false);

        assert_eq!(
            trusted_verification_link("https://auth.qwenwork.ai/verify?t=1"),
            "https://auth.qwenwork.ai/verify?t=1"
        );
        assert_eq!(trusted_verification_link("https://user@qwenwork.ai/v"), "");
        assert_eq!(trusted_verification_link("https://evilqwenwork.ai/v"), "");
        assert_eq!(trusted_verification_link("http://qwenwork.ai/v"), "");
    }
}
