//! Pure browser identity proxy URL parsing, public IP filtering, and launch arguments.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::LazyLock;
use url::Url;

static MAPPED_V4_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^::ffff:(\d+\.\d+\.\d+\.\d+)$").expect("valid regex"));

const BROWSER_ARGS: &[&str] = &[
    "--disable-blink-features=AutomationControlled",
    "--disable-features=IsolateOrigins,site-per-process,BlockInsecurePrivateNetworkRequests,ImprovedCookieControls,SameSiteByDefaultCookies,CookieDeprecationFacilitatedTesting,PrivacySandboxAdsAPIsOverride,Fledge,Topics,AttributionReportingCrossAppWeb,AudioServiceOutOfProcess,ChromeWhatsNewUI,HttpsUpgrades,PasswordImport,PrivacySandboxSettings3,Quic,SafeBrowsing,Translate",
    "--disable-site-isolation-trials",
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-breakpad",
    "--disable-client-side-phishing-detection",
    "--disable-component-extensions-with-background-pages",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-dev-shm-usage",
    "--disable-domain-reliability",
    "--disable-extensions",
    "--disable-gpu",
    "--disable-hang-monitor",
    "--disable-ipc-flooding-protection",
    "--disable-notifications",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--disable-renderer-backgrounding",
    "--disable-setuid-sandbox",
    "--disable-sync",
    "--force-color-profile=srgb",
    "--hide-scrollbars",
    "--metrics-recording-only",
    "--no-first-run",
    "--no-sandbox",
    "--password-store=basic",
    "--use-mock-keychain",
];

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    PublicIpLiteral { host: String },
    IsSocksProxy { proxy_url: Option<String> },
    ProxyHost { proxy_url: Option<String> },
    BrowserArgs { headless: bool },
}

fn is_public_ip(host: &str) -> bool {
    let trimmed = host.trim();
    let stripped = trimmed.strip_prefix('[').unwrap_or(trimmed);
    let stripped = stripped.strip_suffix(']').unwrap_or(stripped);
    let Ok(addr) = IpAddr::from_str(stripped) else {
        return false;
    };
    match addr {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            if a == 0 || a == 10 || a == 127 || a >= 224 {
                return false;
            }
            if a == 100 && (64..=127).contains(&b) {
                return false;
            }
            if a == 169 && b == 254 {
                return false;
            }
            if a == 172 && (16..=31).contains(&b) {
                return false;
            }
            if a == 192 && (b == 168 || b == 0) {
                return false;
            }
            if a == 198 && (b == 18 || b == 19 || b == 51) {
                return false;
            }
            if a == 203 && b == 0 {
                return false;
            }
            true
        }
        IpAddr::V6(_) => {
            let lower = stripped.to_lowercase();
            if lower == "::" || lower == "::1" {
                return false;
            }
            let bytes = lower.as_bytes();
            if bytes.len() >= 2
                && ((bytes[0] == b'f' && (bytes[1] == b'c' || bytes[1] == b'd'))
                    || (bytes[0] == b'f'
                        && bytes[1] == b'e'
                        && bytes.len() >= 3
                        && matches!(bytes[2], b'8' | b'9' | b'a' | b'b')))
            {
                return false;
            }
            if lower.starts_with("2001:db8") {
                return false;
            }
            if let Some(caps) = MAPPED_V4_RE.captures(&lower)
                && let Some(v4) = caps.get(1)
            {
                return is_public_ip(v4.as_str());
            }
            true
        }
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result: Value = match serde_json::from_slice::<Request>(input).ok()? {
        Request::PublicIpLiteral { host } => json!({ "public": is_public_ip(&host) }),
        Request::IsSocksProxy { proxy_url } => {
            let raw = proxy_url.unwrap_or_default().to_lowercase();
            let socks = raw.starts_with("socks4://")
                || raw.starts_with("socks5://")
                || raw.starts_with("socks://")
                || raw.starts_with("socks4a://")
                || raw.starts_with("socks5h://");
            json!({ "socks": socks })
        }
        Request::ProxyHost { proxy_url } => {
            let host = proxy_url
                .and_then(|s| Url::parse(&s).ok())
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            json!({ "host": host })
        }
        Request::BrowserArgs { headless } => {
            let args: Vec<&str> = if headless {
                BROWSER_ARGS.to_vec()
            } else {
                BROWSER_ARGS
                    .iter()
                    .copied()
                    .filter(|a| *a != "--hide-scrollbars" && *a != "--disable-gpu")
                    .collect()
            };
            json!({ "args": args })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_browser_policy_v1(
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
    fn filters_public_ips_and_parses_proxies() {
        assert_eq!(
            eval(json!({"op":"public_ip_literal","host":"1.1.1.1"}))["public"],
            true
        );
        assert_eq!(
            eval(json!({"op":"public_ip_literal","host":"10.0.0.1"}))["public"],
            false
        );
        assert_eq!(
            eval(json!({"op":"public_ip_literal","host":"::ffff:192.168.1.1"}))["public"],
            false
        );
        assert_eq!(
            eval(json!({"op":"public_ip_literal","host":"2001:db8::1"}))["public"],
            false
        );
        assert_eq!(
            eval(json!({"op":"is_socks_proxy","proxy_url":"socks5h://127.0.0.1:9050"}))["socks"],
            true
        );
        assert_eq!(
            eval(json!({"op":"proxy_host","proxy_url":"http://proxy.example:8080"}))["host"],
            "proxy.example"
        );
        assert!(
            eval(json!({"op":"browser_args","headless":false}))["args"]
                .as_array()
                .unwrap()
                .iter()
                .all(|a| a != "--disable-gpu" && a != "--hide-scrollbars")
        );
    }
}
