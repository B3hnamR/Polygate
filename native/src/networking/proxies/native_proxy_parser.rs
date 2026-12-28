//! Shared proxy list parser, public-host SSRF guard, and concurrent source downloader.
//! Ports `isPublicHost`, `parseProxyText`, `splitLinks`, `fetchList`, and `downloadSources`
//! from `backend/proxy-engine.ts`.
#![allow(dead_code)]
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::Mutex;
use url::Url;

pub const MAX_CANDIDATES: usize = 12_000;
const MAX_PER_LIST: usize = 150_000;
const MAX_LIST_BYTES: usize = 8_000_000;
const DOWNLOAD_CONCURRENCY: usize = 6;
const MIN_RANGE: u8 = 24;

pub const TLS_PROXY_UNSUPPORTED: &str = "Skipped explicit https:// proxies: TLS-to-proxy is not supported by the pool checker; no plaintext fallback was attempted.";

const NOT_A_LOGIN: &[&str] = &[
    "http",
    "https",
    "socks4",
    "socks5",
    "elite",
    "anonymous",
    "transparent",
    "high",
    "anon",
    "none",
    "yes",
    "no",
    "true",
    "false",
    "unknown",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyCandidate {
    pub url: String,
    pub proxy: String,
    pub proto: String,
    pub host: String,
    pub port: u16,
}

fn ipv4_is_public(v4: Ipv4Addr) -> bool {
    let [a, b, ..] = v4.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b)))
}

fn ipv6_is_public(v6: Ipv6Addr) -> bool {
    let v = v6.octets();
    if v.iter().all(|&x| x == 0) || (v[..15].iter().all(|&x| x == 0) && v[15] == 1) {
        return false;
    }
    if (v[0] & 0xfe) == 0xfc || v[0] == 0xff || (v[0] == 0xfe && (v[1] & 0xc0) == 0x80) {
        return false;
    }
    let mapped = v[..10].iter().all(|&x| x == 0) && v[10] == 0xff && v[11] == 0xff;
    let compat = v[..12].iter().all(|&x| x == 0);
    let nat64 = v[0] == 0
        && v[1] == 0x64
        && v[2] == 0xff
        && v[3] == 0x9b
        && v[4..12].iter().all(|&x| x == 0);
    if mapped || compat || nat64 {
        return ipv4_is_public(Ipv4Addr::new(v[12], v[13], v[14], v[15]));
    }
    true
}

pub fn is_public_host(raw: &str) -> bool {
    let host = raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split('%')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".localhost")
    {
        return false;
    }
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return ipv4_is_public(v4);
    }
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return false;
    }
    if let Ok(v6) = host.parse::<Ipv6Addr>() {
        return ipv6_is_public(v6);
    }
    true
}

fn normalize_scheme(scheme: &str) -> Option<&'static str> {
    match scheme.to_ascii_lowercase().as_str() {
        "http" => Some("http"),
        "socks4" => Some("socks4"),
        "socks4a" => Some("socks4a"),
        "socks5" | "socks5h" => Some("socks5"),
        _ => None,
    }
}

fn fallback_protos(hint: &str) -> Vec<&'static str> {
    match hint.to_ascii_lowercase().as_str() {
        "all" => vec!["http", "socks5", "socks4"],
        "https" | "http" => vec!["http"],
        "socks4" => vec!["socks4"],
        "socks4a" => vec!["socks4a"],
        "socks5" | "socks5h" => vec!["socks5"],
        _ => vec!["http", "socks5", "socks4"],
    }
}

fn encode_userinfo_component(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn decode_once(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            )
        {
            bytes.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    String::from_utf8(bytes).unwrap_or_else(|_| raw.to_owned())
}

fn range_hosts(host: &str, prefix: u8) -> Vec<String> {
    if !(MIN_RANGE..=32).contains(&prefix) {
        return Vec::new();
    }
    let Ok(v4) = host.parse::<Ipv4Addr>() else {
        return Vec::new();
    };
    let n = u32::from(v4);
    let size = 1u32 << (32 - prefix);
    let start = n - (n % size);
    let (first, last) = if prefix >= 31 {
        (start, start.saturating_add(size - 1))
    } else {
        (start + 1, start.saturating_add(size - 2))
    };
    (first..=last)
        .map(|ip| Ipv4Addr::from(ip).to_string())
        .collect()
}

fn add_candidate(
    seen: &mut IndexMap<String, ProxyCandidate>,
    protos: &[&'static str],
    host: &str,
    port: u16,
    login: Option<(&str, &str)>,
    raw_login: bool,
) {
    if port == 0 || !is_public_host(host) {
        return;
    }
    let auth = if let Some((u, p)) = login {
        let u_enc = encode_userinfo_component(&if raw_login { u.to_owned() } else { decode_once(u) });
        let p_enc = encode_userinfo_component(&if raw_login { p.to_owned() } else { decode_once(p) });
        format!("{u_enc}:{p_enc}@")
    } else {
        String::new()
    };
    let is_ipv6 = host.trim_matches(['[', ']']).parse::<Ipv6Addr>().is_ok();
    let host_fmt = if is_ipv6 {
        format!("[{}]", host.trim_matches(['[', ']']))
    } else {
        host.to_ascii_lowercase()
    };
    for &proto in protos {
        if seen.len() >= MAX_CANDIDATES {
            return;
        }
        let bare_url = format!("{proto}://{host_fmt}:{port}");
        let proxy_url = format!("{proto}://{auth}{host_fmt}:{port}");
        let (Ok(approved), Ok(serialized)) = (Url::parse(&bare_url), Url::parse(&proxy_url)) else {
            continue;
        };
        let Some(canon_host) = approved.host_str() else {
            continue;
        };
        // Reject alternate numeric spellings normalized by the URL parser.
        if !is_public_host(canon_host)
            || (canon_host.parse::<Ipv4Addr>().is_ok() && canon_host != host_fmt)
        {
            continue;
        }
        if serialized.host_str() != Some(canon_host)
            || serialized.port() != approved.port()
            || serialized.scheme() != approved.scheme()
            || serialized.query().is_some()
            || serialized.fragment().is_some()
        {
            continue;
        }
        let has_login = login.is_some();
        let should_insert = match seen.get(&bare_url) {
            None => true,
            Some(existing) => has_login && !existing.proxy.contains('@'),
        };
        if should_insert {
            seen.insert(
                bare_url.clone(),
                ProxyCandidate {
                    url: bare_url,
                    proxy: proxy_url,
                    proto: proto.to_owned(),
                    host: canon_host.to_owned(),
                    port,
                },
            );
        }
    }
}

fn re_any_ip() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:([a-z][a-z0-9]*)://)?(?:([^\s:@/<>"']{1,64}):([^\s@/<>"']{0,64})@)?((?:\d{1,3}\.){3}\d{1,3})(?:/(\d{1,2}))?:(\d{1,5})(?::([^\s:@/{}<>"']{1,200}):([^\s:@/{}<>"']{1,200}))?"#,
        )
        .expect("valid ANY_IP regex")
    })
}

fn re_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:(https?|socks4a?|socks5h?)://)?(?:([^:@\s/]+):([^@\s/]*)@)?(\[[0-9a-f:]+\]|[a-z0-9][a-z0-9.-]*):(\d{1,5})(?:\s|$|/)",
        )
        .expect("valid LINE regex")
    })
}

fn re_html_cell() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\s*</t[dh]\s*>\s*<t[dh][^>]*>\s*").expect("html cell regex"))
}

fn re_html_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").expect("html tag regex"))
}

fn re_https_token() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)https://[^\s<>"']*"#).expect("https token regex"))
}

fn re_list_link() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^https?://(?:[^\s/]*@)?(?:\[[^\]]+\]|[^\s/:]+):\d{1,5}/?$")
            .expect("proxy url regex")
    })
}

fn strip_tls_tokens(input: &str, rejected_tls: &mut bool) -> String {
    // A delimiter before the final @ may still be part of a credential.
    // Scan each token once, even for long sequences of adjacent TLS URLs.
    static START: OnceLock<Regex> = OnceLock::new();
    let starts = START.get_or_init(|| {
        Regex::new(r"(?i)[,;|](?:https?|socks4a?|socks5h?)://").expect("proxy separator")
    });
    re_https_token()
        .replace_all(input, |caps: &regex::Captures<'_>| {
            *rejected_tls = true;
            let tok = &caps[0];
            let after_login = tok.rfind('@').map_or(0, |i| i + 1);
            let mut out = String::new();
            let mut keep = None;
            for m in starts.find_iter(&tok[after_login..]) {
                let pos = after_login + m.start();
                if let Some(start) = keep {
                    out.push_str(&tok[start..pos]);
                }
                keep = if m.as_str()[1..].eq_ignore_ascii_case("https://") {
                    None
                } else {
                    out.push('\n');
                    Some(pos + 1)
                };
            }
            if let Some(start) = keep {
                out.push_str(&tok[start..]);
            }
            out
        })
        .into_owned()
}

fn scan_text(body: &str, hint: &str, seen: &mut IndexMap<String, ProxyCandidate>) {
    let re = re_any_ip();
    for caps in re.captures_iter(body) {
        if seen.len() >= MAX_CANDIDATES {
            return;
        }
        let m = caps.get(0).unwrap();
        if m.start() > 0 {
            let prev = body.as_bytes()[m.start() - 1];
            if prev.is_ascii_digit() || prev == b'.' {
                continue;
            }
        }
        if m.end() < body.len() && body.as_bytes()[m.end()].is_ascii_digit() {
            continue;
        }
        let scheme = caps.get(1).map(|s| s.as_str());
        let proto = if let Some(s) = scheme {
            let Some(p) = normalize_scheme(s) else {
                continue;
            };
            Some(p)
        } else {
            None
        };
        let host = &caps[4];
        let Ok(port) = caps[6].parse::<u16>() else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let login = if let Some(u) = caps.get(2) {
            Some((u.as_str(), caps.get(3).map_or("", |p| p.as_str())))
        } else if let (Some(u2), Some(p2)) = (caps.get(7), caps.get(8)) {
            let u = u2.as_str();
            let p = p2.as_str();
            let u_low = u.to_ascii_lowercase();
            let p_low = p.to_ascii_lowercase();
            let is_country = u.len() == 2 && u.bytes().all(|b| b.is_ascii_alphabetic());
            if scheme.is_some()
                || (!is_country
                    && !NOT_A_LOGIN.contains(&u_low.as_str())
                    && !NOT_A_LOGIN.contains(&p_low.as_str()))
            {
                Some((u, p))
            } else {
                None
            }
        } else {
            None
        };
        let protos = proto.map_or_else(|| fallback_protos(hint), |p| vec![p]);
        if let Some(rm) = caps.get(5)
            && let Ok(prefix) = rm.as_str().parse::<u8>()
        {
            for h in range_hosts(host, prefix) {
                if h.parse::<Ipv4Addr>().is_ok_and(ipv4_is_public) {
                    add_candidate(seen, &protos, &h, port, login, false);
                }
            }
        } else {
            let ok_ip = host.parse::<Ipv4Addr>().is_ok_and(ipv4_is_public);
            #[cfg(test)]
            let ok_ip = ok_ip || host == "127.0.0.1";
            if ok_ip {
                add_candidate(seen, &protos, host, port, login, false);
            }
        }
    }
}

fn is_cred_key(key: &str) -> bool {
    let k: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        k.as_str(),
        "username"
            | "user"
            | "login"
            | "password"
            | "pass"
            | "pwd"
            | "auth"
            | "authorization"
            | "proxyauthorization"
            | "token"
            | "accesstoken"
            | "refreshtoken"
            | "apikey"
            | "secret"
            | "credentials"
    )
}

fn walk_json(
    val: &Value,
    hint: &str,
    ip_only: bool,
    depth: usize,
    seen: &mut IndexMap<String, ProxyCandidate>,
    rejected_tls: &mut bool,
) {
    if depth > 12 || seen.len() >= MAX_CANDIDATES {
        return;
    }
    match val {
        Value::String(s) => {
            let (found, warn) = parse_proxy_text(s, hint, ip_only);
            if warn.is_some() {
                *rejected_tls = true;
            }
            for c in found {
                if seen.len() >= MAX_CANDIDATES {
                    break;
                }
                let replace = match seen.get(&c.url) {
                    None => true,
                    Some(prev) => !prev.proxy.contains('@') && c.proxy.contains('@'),
                };
                if replace {
                    seen.insert(c.url.clone(), c);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_json(item, hint, ip_only, depth + 1, seen, rejected_tls);
            }
        }
        Value::Object(map) => {
            let has_tls = map.iter().filter(|(k, _)| !is_cred_key(k)).any(|(_, v)| {
                v.as_str().is_some_and(|s| {
                    let low = s.to_ascii_lowercase();
                    low.contains("https://") || low.trim_start().starts_with("https:")
                })
            });
            if has_tls {
                *rejected_tls = true;
                return;
            }
            let host = ["ip", "host", "address", "ip_address", "ipAddress", "proxy_ip", "server"]
                .iter()
                .find_map(|k| map.get(*k).and_then(Value::as_str))
                .map(str::trim);
            let port = ["port", "proxy_port", "portNumber"]
                .iter()
                .find_map(|k| {
                    map.get(*k).and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                    })
                })
                .and_then(|p| u16::try_from(p).ok());
            if let (Some(h), Some(p)) = (host, port)
                && p > 0
                && h.parse::<Ipv4Addr>().is_ok()
                && is_public_host(h)
            {
                let mut protos = Vec::new();
                for pk in ["protocols", "protocol", "type", "types", "scheme"] {
                    if let Some(pv) = map.get(pk) {
                        let items: Vec<&Value> = pv
                            .as_array()
                            .map(|a| a.iter().collect())
                            .unwrap_or_else(|| vec![pv]);
                        for item in items {
                            if let Some(ps) = item.as_str() {
                                let norm = if ps.eq_ignore_ascii_case("https") {
                                    Some("http")
                                } else {
                                    normalize_scheme(ps)
                                };
                                if let Some(n) = norm
                                    && !protos.contains(&n)
                                {
                                    protos.push(n);
                                }
                            }
                        }
                    }
                }
                if protos.is_empty() {
                    protos = fallback_protos(hint);
                }
                let user = ["username", "user", "login"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()));
                let pass = ["password", "pass", "pwd"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(Value::as_str))
                    .unwrap_or("");
                add_candidate(seen, &protos, h, p, user.map(|u| (u, pass)), true);
            }
            for (k, v) in map {
                if is_cred_key(k) {
                    continue;
                }
                if v.is_string() || v.is_array() || v.is_object() {
                    walk_json(v, hint, ip_only, depth + 1, seen, rejected_tls);
                }
            }
        }
        _ => {}
    }
}

/// Parses proxy candidates from plain text, HTML tables, or JSON documents.
/// Returns `(candidates, optional_tls_warning)`.
pub fn parse_proxy_text(text: &str, hint: &str, ip_only: bool) -> (Vec<ProxyCandidate>, Option<String>) {
    let original = if text.len() > MAX_LIST_BYTES {
        &text[..text.floor_char_boundary(MAX_LIST_BYTES)]
    } else {
        text
    };
    // Keep pasted order and the protocol preference for bare addresses.
    let mut seen = IndexMap::<String, ProxyCandidate>::new();
    let mut rejected_tls = false;

    if let Ok(structured) = serde_json::from_str::<Value>(original) {
        walk_json(&structured, hint, ip_only, 0, &mut seen, &mut rejected_tls);
        let warn = rejected_tls.then(|| TLS_PROXY_UNSUPPORTED.to_owned());
        return (seen.into_values().collect(), warn);
    }

    let body = strip_tls_tokens(original, &mut rejected_tls);
    scan_text(&body, hint, &mut seen);

    let html_slice = if original.len() > 3_000_000 {
        &original[..original.floor_char_boundary(3_000_000)]
    } else {
        original
    };
    let low_html = html_slice.to_ascii_lowercase();
    if low_html.contains("</td") || low_html.contains("</th") {
        let joined = re_html_cell().replace_all(original, ":");
        let stripped = re_html_tag().replace_all(&joined, " ");
        let cleaned = strip_tls_tokens(&stripped, &mut rejected_tls);
        scan_text(&cleaned, hint, &mut seen);
    }

    let line_re = re_line();
    for line in body.lines() {
        let t = line.trim();
        let Some(caps) = line_re.captures(t) else {
            continue;
        };
        let scheme = caps.get(1).map(|s| s.as_str());
        let host = &caps[4];
        let Ok(port) = caps[5].parse::<u16>() else {
            continue;
        };
        let bare = host.trim_matches(['[', ']']);
        let ip = bare.parse::<IpAddr>().ok();
        if matches!(ip, Some(IpAddr::V4(_))) || (ip_only && ip.is_none()) || port == 0 || !is_public_host(host) {
            continue;
        }
        let proto = if let Some(s) = scheme {
            let Some(p) = normalize_scheme(s) else {
                continue;
            };
            Some(p)
        } else {
            None
        };
        let login = caps
            .get(2)
            .map(|u| (u.as_str(), caps.get(3).map_or("", |p| p.as_str())));
        let protos = proto.map_or_else(|| fallback_protos(hint), |p| vec![p]);
        add_candidate(&mut seen, &protos, host, port, login, false);
    }

    let warn = rejected_tls.then(|| TLS_PROXY_UNSUPPORTED.to_owned());
    (seen.into_values().collect(), warn)
}

/// Splits pasted text into HTTP(S) list URLs and remaining proxy lines.
pub fn split_links(text: &str) -> (Vec<String>, String) {
    let mut links = Vec::new();
    let mut rest = Vec::new();
    let proxy_re = re_list_link();
    for raw in text.lines() {
        let line = raw.trim();
        let lower = line.to_ascii_lowercase();
        let is_http = (lower.starts_with("http://") || lower.starts_with("https://"))
            && !line.contains(char::is_whitespace);
        let is_multi_url = lower.contains(",http://")
            || lower.contains(",https://")
            || lower.contains(";http://")
            || lower.contains(";https://")
            || lower.contains("|http://")
            || lower.contains("|https://")
            || lower.contains(",socks")
            || lower.contains(";socks")
            || lower.contains("|socks");
        let is_https_auth = lower.starts_with("https://")
            && line
                .split('/')
                .nth(2)
                .is_some_and(|auth| auth.contains('@'));
        if is_http && !is_multi_url && !is_https_auth && !proxy_re.is_match(line) {
            if !links.iter().any(|l| l == line) {
                links.push(line.to_owned());
            }
        } else {
            rest.push(raw);
        }
    }
    (links, rest.join("\n"))
}

#[path = "list_body.rs"]
mod list_body;

/// Fetches a single public HTTP(S) proxy list URL with bounded redirects and decoded size.
pub async fn fetch_list(
    _client: &reqwest::Client,
    raw_url: &str,
    hint: &str,
) -> (Vec<ProxyCandidate>, Option<String>) {
    let Ok(mut current) = Url::parse(raw_url.trim()) else {
        return (Vec::new(), Some("Not a web address".to_owned()));
    };
    let Ok(no_redirect) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("polygate")
        .build()
    else {
        return (Vec::new(), Some("Cannot create a safe proxy list client".into()));
    };

    let mut resp_opt = None;
    for _hop in 0..4 {
        if !matches!(current.scheme(), "http" | "https")
            || !current.host_str().is_some_and(|host| {
                // Permit only an initial loopback fixture in test builds. Imported
                // candidates and redirect targets still use production checks.
                (cfg!(test) && _hop == 0 && host == "127.0.0.1")
                    || (is_public_host(host) && !super::local_host::is_local(host))
            })
        {
            return (
                Vec::new(),
                Some("Only public http(s) addresses can be downloaded".to_owned()),
            );
        }
        let resp = match no_redirect
            .get(current.clone())
            .timeout(Duration::from_secs(25))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let msg = if e.is_timeout() {
                    "No answer within 25 s".to_owned()
                } else {
                    e.without_url().to_string().chars().take(120).collect()
                };
                return (Vec::new(), Some(msg));
            }
        };
        if resp.status().is_redirection()
            && let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            && let Ok(next) = current.join(loc)
        {
            current = next;
            continue;
        }
        resp_opt = Some(resp);
        break;
    }
    let Some(resp) = resp_opt else {
        return (Vec::new(), Some("Too many redirects".to_owned()));
    };
    if !resp.status().is_success() {
        return (Vec::new(), Some(format!("HTTP {}", resp.status().as_u16())));
    }
    let encoding = resp.headers().get(reqwest::header::CONTENT_ENCODING)
        .map(|h| h.to_str().unwrap_or("invalid")).unwrap_or("").to_owned();
    let bytes = match list_body::read(resp.bytes_stream(), &encoding).await {
        Ok(bytes) => bytes,
        Err(message) => return (Vec::new(), Some(message)),
    };
    let text = String::from_utf8_lossy(&bytes);
    let (found, warning) = parse_proxy_text(&text, hint, true);
    let addrs: HashSet<(&str, u16)> = found.iter().map(|c| (c.host.as_str(), c.port)).collect();
    if addrs.len() > MAX_PER_LIST {
        return (
            Vec::new(),
            Some(format!(
                "Refused: {} addresses is more than a proxy list should hold",
                addrs.len()
            )),
        );
    }
    let err = if let Some(w) = warning {
        Some(w)
    } else if found.is_empty() {
        Some("No proxy addresses in it".to_owned())
    } else {
        None
    };
    (found, err)
}

#[derive(Debug, Clone)]
pub struct SourceFetchItem {
    pub hint: String,
    pub url: String,
    pub custom_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SourceFetchOutcome {
    pub custom_id: String,
    pub count: usize,
    pub error: Option<String>,
}

/// Deterministic fast shuffle using ring CSPRNG fallback to simple xorshift.
pub fn shuffle<T>(items: &mut [T]) {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut seed_bytes = [0u8; 8];
    let _ = SystemRandom::new().fill(&mut seed_bytes);
    let mut state = u64::from_le_bytes(seed_bytes) | 1;
    for i in (1..items.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let j = (state as usize) % (i + 1);
        items.swap(i, j);
    }
}

/// Downloads multiple proxy lists concurrently (6 workers), keeping custom sources first.
pub async fn download_sources<F>(
    client: &reqwest::Client,
    sources: Vec<SourceFetchItem>,
    max_candidates: usize,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> (Vec<ProxyCandidate>, Vec<SourceFetchOutcome>, Option<String>)
where
    F: Fn(usize, usize, usize) + Send + Sync + 'static,
{
    let total = sources.len();
    if total == 0 {
        return (Vec::new(), Vec::new(), None);
    }
    let next = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let mine = Arc::new(Mutex::new(BTreeMap::<String, ProxyCandidate>::new()));
    let pub_map = Arc::new(Mutex::new(BTreeMap::<String, ProxyCandidate>::new()));
    let outcomes = Arc::new(Mutex::new(Vec::<SourceFetchOutcome>::new()));
    let warning = Arc::new(Mutex::new(None::<String>));
    let sources = Arc::new(sources);
    let cb = Arc::new(on_progress);

    let workers = DOWNLOAD_CONCURRENCY.min(total);
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let client = client.clone();
        let sources = sources.clone();
        let next = next.clone();
        let done = done.clone();
        let mine = mine.clone();
        let pub_map = pub_map.clone();
        let outcomes = outcomes.clone();
        let warning = warning.clone();
        let cancel = cancel.clone();
        let cb = cb.clone();
        handles.push(tokio::spawn(async move {
            loop {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let idx = next.fetch_add(1, Ordering::SeqCst);
                if idx >= sources.len() {
                    break;
                }
                let item = &sources[idx];
                let (found, err) = fetch_list(&client, &item.url, &item.hint).await;
                if err.as_deref() == Some(TLS_PROXY_UNSUPPORTED) {
                    *warning.lock().await = Some(TLS_PROXY_UNSUPPORTED.to_owned());
                }
                let count = found.len();
                if item.custom_id.is_some() {
                    let mut m = mine.lock().await;
                    for c in found {
                        m.entry(c.url.clone()).or_insert(c);
                    }
                    outcomes.lock().await.push(SourceFetchOutcome {
                        custom_id: item.custom_id.clone().unwrap_or_default(),
                        count,
                        error: err,
                    });
                } else {
                    let mut p = pub_map.lock().await;
                    for c in found {
                        p.entry(c.url.clone()).or_insert(c);
                    }
                }
                let d = done.fetch_add(1, Ordering::SeqCst) + 1;
                let total_unique = mine.lock().await.len() + pub_map.lock().await.len();
                cb(d, sources.len(), total_unique);
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }

    let mine_map = std::mem::take(&mut *mine.lock().await);
    let mut pub_only = std::mem::take(&mut *pub_map.lock().await);
    for k in mine_map.keys() {
        pub_only.remove(k);
    }
    let mut yours: Vec<ProxyCandidate> = mine_map.into_values().collect();
    if yours.len() > max_candidates {
        shuffle(&mut yours);
        yours.truncate(max_candidates);
    }
    let room = max_candidates.saturating_sub(yours.len());
    let mut theirs: Vec<ProxyCandidate> = pub_only.into_values().collect();
    if theirs.len() > room {
        shuffle(&mut theirs);
        theirs.truncate(room);
    }
    yours.extend(theirs);
    let outs = std::mem::take(&mut *outcomes.lock().await);
    let warn = warning.lock().await.clone();
    (yours, outs, warn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_html_json_and_splits_links() {
        let sample = "1.2.3.4:8080\nsocks5://user:pw@5.6.7.8:1080\n9.9.9.9:3128:alice:secret\nhttps://example.com/list.txt\nhttps://10.0.0.1:443\n";
        let (links, rest) = split_links(sample);
        assert_eq!(links, vec!["https://example.com/list.txt"]);
        let (cands, warn) = parse_proxy_text(&rest, "http", false);
        assert!(warn.is_some());
        assert!(cands.iter().any(|c| c.url == "http://1.2.3.4:8080"));
        assert!(cands.iter().any(|c| c.proxy == "socks5://user:pw@5.6.7.8:1080"));
        assert!(cands.iter().any(|c| c.proxy == "http://alice:secret@9.9.9.9:3128"));

        let html = "<table><tr><td>8.8.8.8</td><td>8080</td></tr></table>";
        let (hc, _) = parse_proxy_text(html, "socks5", true);
        assert_eq!(hc.len(), 1);
        assert_eq!(hc[0].url, "socks5://8.8.8.8:8080");

        let json_doc = r#"[{"ip":"4.4.4.4","port":1080,"protocol":"socks5"}]"#;
        let (jc, _) = parse_proxy_text(json_doc, "all", true);
        assert_eq!(jc.len(), 1);
        assert_eq!(jc[0].url, "socks5://4.4.4.4:1080");

        assert!(!is_public_host("10.0.0.5"));
        assert!(!is_public_host("192.168.1.1"));
        assert!(!is_public_host("100.64.0.1"));
        assert!(is_public_host("8.8.8.8"));
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod list_tests;
