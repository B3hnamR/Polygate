//! Dashboard host pinning, trusted-proxy IP resolution, HTTPS, and password rules.
//! Receives only headers/hostnames/flags; never receives passwords or session tokens.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

static LOOPBACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:127\.0\.0\.1|localhost|\[?::1\]?)$").expect("valid regex")
});
static DASHBOARD_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/[A-Za-z0-9._~-]+(?:/[A-Za-z0-9._~-]+)*/?$").expect("valid regex")
});

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    DashboardPath {
        raw: String,
    },
    HostAllowed {
        #[serde(rename = "hostHeader")]
        host_header: String,
        #[serde(rename = "allowAnyHost")]
        allow_any_host: bool,
        #[serde(rename = "allowedHosts")]
        allowed_hosts: Vec<String>,
        #[serde(rename = "httpsActive")]
        https_active: bool,
        #[serde(rename = "httpsDomain")]
        https_domain: Option<String>,
        #[serde(rename = "httpsIp")]
        https_ip: Option<String>,
    },
    ClientIp {
        #[serde(rename = "trustProxy")]
        trust_proxy: bool,
        #[serde(rename = "proxyHops")]
        proxy_hops: usize,
        #[serde(rename = "forwardedFor")]
        forwarded_for: String,
        #[serde(rename = "remoteAddress")]
        remote_address: String,
    },
    IsHttps {
        #[serde(rename = "socketEncrypted")]
        socket_encrypted: bool,
        #[serde(rename = "cookieSecure")]
        cookie_secure: String,
        #[serde(rename = "trustProxy")]
        trust_proxy: bool,
        #[serde(rename = "forwardedProto")]
        forwarded_proto: String,
    },
    PasswordChange {
        #[serde(rename = "envManaged")]
        env_managed: bool,
        #[serde(rename = "retryAfter")]
        retry_after: i64,
        #[serde(rename = "currentMatches")]
        current_matches: bool,
        #[serde(rename = "nextLen")]
        next_len: usize,
    },
}

fn bare(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase()
}

fn host_name(header: &str) -> String {
    if header.starts_with('[') {
        header
            .find(']')
            .map(|end| header[..=end].to_lowercase())
            .unwrap_or_else(|| header.to_lowercase())
    } else if let Some((left, _)) = header.rsplit_once(':') {
        if left.chars().all(|c| !c.is_whitespace())
            && header[left.len() + 1..].chars().all(|c| c.is_ascii_digit())
            && !header[left.len() + 1..].is_empty()
        {
            left.to_lowercase()
        } else {
            header.to_lowercase()
        }
    } else {
        header.to_lowercase()
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::DashboardPath { raw } => {
            let trimmed = raw.trim();
            let path = if DASHBOARD_PATH.is_match(trimmed)
                && !trimmed.split('/').any(|p| p == "." || p == "..")
            {
                trimmed.trim_end_matches('/')
            } else {
                ""
            };
            json!({ "path": path })
        }
        Request::HostAllowed {
            host_header,
            allow_any_host,
            allowed_hosts,
            https_active,
            https_domain,
            https_ip,
        } => {
            let name = host_name(&host_header);
            let bare_name = bare(&name);
            let allowed = allow_any_host
                || LOOPBACK.is_match(&name)
                || allowed_hosts.iter().any(|h| bare(h) == bare_name)
                || (https_active
                    && [https_domain.as_deref(), https_ip.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|h| !h.is_empty() && bare(h) == bare_name));
            json!({ "allowed": allowed })
        }
        Request::ClientIp {
            trust_proxy,
            proxy_hops,
            forwarded_for,
            remote_address,
        } => {
            let ip = if trust_proxy && proxy_hops > 0 {
                let chain: Vec<&str> = forwarded_for
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if chain.len() >= proxy_hops {
                    chain[chain.len() - proxy_hops].to_owned()
                } else {
                    remote_address
                }
            } else {
                remote_address
            };
            json!({ "ip": ip })
        }
        Request::IsHttps {
            socket_encrypted,
            cookie_secure,
            trust_proxy,
            forwarded_proto,
        } => {
            let https = if socket_encrypted {
                true
            } else if cookie_secure == "1" {
                true
            } else if cookie_secure == "0" {
                false
            } else {
                trust_proxy
                    && forwarded_proto
                        .split(',')
                        .next()
                        .is_some_and(|p| p.trim() == "https")
            };
            json!({ "https": https })
        }
        Request::PasswordChange {
            env_managed,
            retry_after,
            current_matches,
            next_len,
        } => {
            let error = if env_managed {
                Some("env_managed")
            } else if retry_after > 0 {
                Some("rate_limited")
            } else if !current_matches {
                Some("wrong_password")
            } else if next_len < 12 {
                Some("too_short")
            } else {
                None
            };
            json!({ "ok": error.is_none(), "error": error })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dashboard_auth_policy_v1(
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
    fn validates_paths_hosts_proxy_chain_and_password_rules() {
        assert_eq!(
            eval(json!({"op":"dashboard_path","raw":"/polygate/"}))["path"],
            "/polygate"
        );
        assert_eq!(
            eval(json!({"op":"dashboard_path","raw":"/a/../b"}))["path"],
            ""
        );
        assert_eq!(
            eval(
                json!({"op":"host_allowed","hostHeader":"[::1]:14317","allowAnyHost":false,"allowedHosts":[],"httpsActive":false,"httpsDomain":null,"httpsIp":null})
            )["allowed"],
            true
        );
        assert_eq!(
            eval(
                json!({"op":"client_ip","trustProxy":true,"proxyHops":2,"forwardedFor":"evil, 1.2.3.4, 10.0.0.1","remoteAddress":"10.0.0.2"})
            )["ip"],
            "1.2.3.4"
        );
        assert_eq!(
            eval(
                json!({"op":"password_change","envManaged":false,"retryAfter":0,"currentMatches":true,"nextLen":11})
            )["error"],
            "too_short"
        );
    }
}
