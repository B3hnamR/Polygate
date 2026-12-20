//! Native Rust OpenCode Free update handshake and CLI gate error classification.
//! Ported from `vendor/bridge/identity.js` (`resolveRelease`) and `server.js`
//! (`isFreeTierCliGateError`), routed through BoringSSL `opencode_http`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::opencode_http;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

pub const UPDATE_API_BASE: &str = "https://opencode.ai/update/api";
pub const ATOM_URL: &str = "https://github.com/anomalyco/opencode/releases.atom";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInfo {
    pub version: Option<String>,
    pub sha: Option<String>,
    pub minimum: bool,
    pub active: bool,
    pub channel: String,
    pub source: String,
    pub stale: bool,
    pub degraded: Option<String>,
    pub error: Option<String>,
}

fn is_semver(v: &str) -> bool {
    let mut parts = v.split('.');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(a), Some(b), Some(c), None) => [a, b, c]
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|ch| ch.is_ascii_digit())),
        _ => false,
    }
}

fn parse_triple(v: &str) -> Option<(u64, u64, u64)> {
    let mut parts = v.split('.');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let c = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

pub fn sort_versions(list: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out: Vec<String> = list
        .iter()
        .filter(|v| is_semver(v) && seen.insert((*v).clone()))
        .cloned()
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(parse_triple(a)));
    out
}

pub fn parse_atom_versions(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut rest = xml;
    let mut rest_lower = lower.as_str();
    while let Some(start) = rest_lower.find("<title>") {
        let after = start + "<title>".len();
        rest = &rest[after..];
        rest_lower = &rest_lower[after..];
        let Some(end) = rest_lower.find("</title>") else {
            break;
        };
        let raw = rest[..end].trim();
        let trimmed = raw
            .strip_prefix('v')
            .or_else(|| raw.strip_prefix('V'))
            .unwrap_or(raw);
        if is_semver(trimmed) {
            found.push(trimmed.to_owned());
        }
        let next = end + "</title>".len();
        rest = &rest[next..];
        rest_lower = &rest_lower[next..];
    }
    sort_versions(&found)
}

pub fn select_version(versions: &[String], major_pin: Option<&str>) -> Option<String> {
    if let Some(pin) = major_pin
        && !pin.is_empty()
        && pin.bytes().all(|b| b.is_ascii_digit())
    {
        return versions
            .iter()
            .find(|v| v.split('.').next() == Some(pin))
            .cloned();
    }
    versions.first().cloned()
}

pub fn is_cli_gate_error(status: u16, err_type: &str, err_msg: &str) -> bool {
    if err_type == "FreeTierError" || err_type == "UpgradeRequired" || status == 426 {
        return true;
    }
    if status != 403 && status != 401 {
        return false;
    }
    let m = err_msg.to_ascii_lowercase();
    [
        "freetiererror",
        "free tier",
        "free models",
        "opencode cli",
        "only available in opencode",
        "upgrade required",
        "or newer is required",
    ]
    .iter()
    .any(|needle| m.contains(needle))
}

fn clone_exit(exit: &Exit) -> Exit {
    match exit {
        Exit::Direct {} => Exit::Direct {},
        Exit::Proxy { url } => Exit::Proxy { url: url.clone() },
        Exit::Relay { url, key, avoid } => Exit::Relay {
            url: url.clone(),
            key: key.clone(),
            avoid: avoid.clone(),
        },
    }
}

fn is_hex_sha(raw: &str) -> bool {
    (7..=40).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn fetch_body(url: &str, exit: Exit, user_agent: &str) -> Result<Vec<u8>, String> {
    let transport: opencode_http::Transport = serde_json::from_value(serde_json::json!({
        "method": "GET",
        "headers": {
            "accept": "*/*",
            "user-agent": user_agent,
        }
    }))
    .map_err(|e| e.to_string())?;
    let resp = opencode_http::send(exit, url.to_owned(), transport)
        .await
        .map_err(|s| format!("HTTP {s}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    Ok(bytes.to_vec())
}

/// Resolves the authoritative OpenCode CLI release via the update API, falling back
/// to GitHub's `releases.atom` feed and finally any previously known `last_release`.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_release(
    update_api_base: &str,
    atom_url: &str,
    channel: &str,
    current_version: &str,
    user_agent: &str,
    major_pin: Option<&str>,
    exit: Exit,
    last_release: Option<&ReleaseInfo>,
) -> ReleaseInfo {
    let base = update_api_base.trim_end_matches('/');
    let url = format!("{base}/{channel}/cli/npm?current={current_version}");
    let primary_err = match fetch_body(&url, clone_exit(&exit), user_agent).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(data) => {
                if let Some(version) = data.get("version").and_then(Value::as_str)
                    && !version.is_empty()
                {
                    let sha = data
                        .get("metadata")
                        .and_then(|m| m.get("github"))
                        .and_then(|g| g.get("sha"))
                        .and_then(Value::as_str)
                        .filter(|s| is_hex_sha(s))
                        .map(str::to_owned);
                    return ReleaseInfo {
                        version: Some(version.to_owned()),
                        sha,
                        minimum: data
                            .get("minimum")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        active: data.get("active").and_then(Value::as_bool).unwrap_or(true),
                        channel: data
                            .get("channel")
                            .and_then(Value::as_str)
                            .unwrap_or(channel)
                            .to_owned(),
                        source: "update-api".into(),
                        stale: false,
                        degraded: None,
                        error: None,
                    };
                }
                "update service returned no version".to_owned()
            }
            Err(e) => e.to_string(),
        },
        Err(e) => e,
    };

    match fetch_body(atom_url, exit, user_agent).await {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(version) = select_version(&parse_atom_versions(&text), major_pin) {
                return ReleaseInfo {
                    version: Some(version),
                    sha: None,
                    minimum: false,
                    active: true,
                    channel: channel.to_owned(),
                    source: "atom-feed".into(),
                    stale: false,
                    degraded: Some(format!("update-api: {primary_err}")),
                    error: None,
                };
            }
            let error = format!("update-api: {primary_err}; atom-feed: no version found");
            stale_or_empty(last_release, channel, error)
        }
        Err(feed_err) => {
            let error = format!("update-api: {primary_err}; atom-feed: {feed_err}");
            stale_or_empty(last_release, channel, error)
        }
    }
}

fn stale_or_empty(last: Option<&ReleaseInfo>, channel: &str, error: String) -> ReleaseInfo {
    if let Some(prev) = last {
        let mut copy = prev.clone();
        copy.stale = true;
        copy.error = Some(error);
        return copy;
    }
    ReleaseInfo {
        version: None,
        sha: None,
        minimum: false,
        active: true,
        channel: channel.to_owned(),
        source: "none".into(),
        stale: true,
        degraded: None,
        error: Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::StatusCode, routing::get};
    use serde_json::json;
    use tokio::net::TcpListener;

    #[test]
    fn parses_atom_versions_pins_major_and_classifies_gate_errors() {
        let xml = r#"<feed><title>Releases</title><entry><title>v2.6.1</title></entry><entry><title>v3.0.0</title></entry><entry><title>v2.6.10</title></entry><entry><title>v2.6.1</title></entry></feed>"#;
        let parsed = parse_atom_versions(xml);
        assert_eq!(parsed, vec!["3.0.0", "2.6.10", "2.6.1"]);
        assert_eq!(select_version(&parsed, None).as_deref(), Some("3.0.0"));
        assert_eq!(
            select_version(&parsed, Some("2")).as_deref(),
            Some("2.6.10")
        );

        assert!(is_cli_gate_error(426, "", ""));
        assert!(is_cli_gate_error(403, "FreeTierError", ""));
        assert!(is_cli_gate_error(
            403,
            "",
            "Free models are only available in OpenCode CLI"
        ));
        assert!(!is_cli_gate_error(429, "", "rate limited"));
        assert!(!is_cli_gate_error(500, "", "free tier"));
    }

    #[tokio::test]
    async fn resolves_update_api_and_falls_back_to_atom_feed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/ok/latest/cli/npm",
                get(|| async {
                    axum::Json(json!({
                        "version": "2.6.5",
                        "minimum": true,
                        "active": true,
                        "metadata": { "github": { "sha": "0123456789abcdef0123456789abcdef01234567" } }
                    }))
                }),
            )
            .route(
                "/down/latest/cli/npm",
                get(|| async { StatusCode::BAD_GATEWAY }),
            )
            .route(
                "/releases.atom",
                get(|| async { "<feed><entry><title>v2.6.4</title></entry></feed>" }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let primary = resolve_release(
            &format!("http://{addr}/ok"),
            &format!("http://{addr}/releases.atom"),
            "latest",
            "2.6.3",
            "opencode/latest/2.6.3/cli",
            None,
            Exit::Direct {},
            None,
        )
        .await;
        assert_eq!(primary.source, "update-api");
        assert_eq!(primary.version.as_deref(), Some("2.6.5"));
        assert!(primary.minimum);
        assert_eq!(
            primary.sha.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );

        let fallback = resolve_release(
            &format!("http://{addr}/down"),
            &format!("http://{addr}/releases.atom"),
            "latest",
            "2.6.3",
            "opencode/latest/2.6.3/cli",
            Some("2"),
            Exit::Direct {},
            None,
        )
        .await;
        assert_eq!(fallback.source, "atom-feed");
        assert_eq!(fallback.version.as_deref(), Some("2.6.4"));
        assert!(fallback.degraded.is_some());
    }
}
