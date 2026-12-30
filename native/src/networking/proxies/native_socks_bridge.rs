//! Local HTTP-to-SOCKS4/4a/5 proxy bridge.
//! Mirrors `backend/socks-bridge.ts`: exposes a loopback HTTP proxy (`CONNECT` and
//! absolute-form `http://` requests) backed by a SOCKS upstream so Python `urllib`
//! (e.g. `resources/generator/fingerprint.py:exit_ip_geo`) can tunnel through
//! Surfshark, Psiphon, WARP, and SOCKS pool exits.
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

const HEADER_LIMIT: usize = 16 * 1024;
const MAX_BRIDGES: usize = 64;
const IDLE_MS: u64 = 10 * 60 * 1_000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocksUpstream {
    pub version: u8,
    pub remote_dns: bool,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

struct BridgeEntry {
    listener: tokio::task::JoinHandle<()>,
    url: String,
    active: Arc<AtomicUsize>,
    last_ms: Arc<AtomicU64>,
    shutdown: Arc<Notify>,
}

impl Drop for BridgeEntry {
    fn drop(&mut self) {
        // A single accept loop owns this notification. Retain the permit
        // even if the task hasn't started listening yet.
        self.shutdown.notify_one();
    }
}

struct ActiveGuard {
    active: Arc<AtomicUsize>,
    last_ms: Arc<AtomicU64>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
        self.last_ms.store(now_ms(), Ordering::Release);
    }
}

static BRIDGES: OnceLock<Mutex<HashMap<String, BridgeEntry>>> = OnceLock::new();

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn pct_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            if bytes[i]==b'%' { return None; }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn key_of(up: &SocksUpstream) -> String {
    serde_json::json!([
        up.version,
        up.remote_dns,
        up.username.as_deref().unwrap_or(""),
        up.password.as_deref().unwrap_or(""),
        up.host,
        up.port,
    ])
    .to_string()
}

fn socks5_reply_name(code: u8) -> &'static str {
    match code {
        0 => "succeeded",
        1 => "general failure",
        2 => "connection not allowed",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "TTL expired",
        7 => "command not supported",
        8 => "address type not supported",
        _ => "unknown error",
    }
}

/// Parses `socks4://`, `socks4a://`, `socks5://`, or `socks5h://` URLs.
/// Returns `None` for non-SOCKS URLs.
pub fn parse_socks_url(raw: &str) -> Option<SocksUpstream> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    let (version, remote_dns) = match url.scheme().to_ascii_lowercase().as_str() {
        "socks4" => (4, false),
        "socks4a" => (4, true),
        "socks5" | "socks5h" => (5, false),
        _ => return None,
    };
    let host = url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if host.is_empty() {
        return None;
    }
    let port = url.port().unwrap_or(1080);
    let username = if url.username().is_empty() {
        None
    } else {
        Some(pct_decode(url.username())?)
    };
    let password = match url.password().filter(|s| !s.is_empty()) {
        Some(raw) => Some(pct_decode(raw)?),
        None => None,
    };
    Some(SocksUpstream {
        version,
        remote_dns,
        host,
        port,
        username,
        password,
    })
}

/// Returns a local `http://127.0.0.1:<port>` proxy URL bridging a SOCKS upstream,
/// or returns `raw` unchanged when it is not a SOCKS URL or no Tokio runtime is active.
pub fn bridge_socks_url(raw: &str) -> String {
    bridge_with_registry(raw, BRIDGES.get_or_init(|| Mutex::new(HashMap::new())))
}

fn bridge_with_registry(raw: &str, registry: &Mutex<HashMap<String, BridgeEntry>>) -> String {
    open_bridge(raw,registry,now_ms(),||std::net::TcpListener::bind("127.0.0.1:0"))
}

fn open_bridge(
    raw: &str,
    registry: &Mutex<HashMap<String, BridgeEntry>>,
    now: u64,
    bind: impl FnOnce() -> std::io::Result<std::net::TcpListener>,
) -> String {
    let Some(up) = parse_socks_url(raw) else {
        return raw.to_owned();
    };
    let key = key_of(&up);
    let mut map = registry
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // An accept error or a stopped runtime must not leave a dead cache hit.
    map.retain(|_, entry| {
        !entry.listener.is_finished() && (entry.active.load(Ordering::Acquire) != 0
            || now.saturating_sub(entry.last_ms.load(Ordering::Acquire)) < IDLE_MS)
    });

    if let Some(existing) = map.get(&key) {
        existing.last_ms.store(now, Ordering::Release);
        return existing.url.clone();
    }

    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return raw.to_owned();
    };

    let Ok(std_listener) = bind() else {
        return raw.to_owned();
    };
    let Ok(local_addr) = std_listener.local_addr() else {
        return raw.to_owned();
    };
    if std_listener.set_nonblocking(true).is_err() {
        return raw.to_owned();
    }
    let _guard = handle.enter();
    let Ok(listener) = TcpListener::from_std(std_listener) else {
        return raw.to_owned();
    };
    drop(_guard);

    // Retire idle listeners first. Already accepted sockets live in their own
    // tasks and keep running even when every listener has an active socket.
    if map.len() >= MAX_BRIDGES
        && let Some(oldest) = map.iter().min_by_key(|(_, entry)| (
            entry.active.load(Ordering::Acquire) != 0,
            entry.last_ms.load(Ordering::Acquire),
        )).map(|(key, _)| key.clone())
    {
        map.remove(&oldest);
    }

    let url = format!("http://127.0.0.1:{}", local_addr.port());
    let active = Arc::new(AtomicUsize::new(0));
    let last_ms = Arc::new(AtomicU64::new(now));
    let shutdown = Arc::new(Notify::new());
    let up_arc = Arc::new(up);

    let task_active = active.clone();
    let task_last = last_ms.clone();
    let task_shutdown = shutdown.clone();
    let listener_task = handle.spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = task_shutdown.notified() => break,
                res = listener.accept() => {
                    let Ok((client, _)) = res else {
                        break;
                    };
                    task_active.fetch_add(1, Ordering::AcqRel);
                    let guard = ActiveGuard {
                        active: task_active.clone(),
                        last_ms: task_last.clone(),
                    };
                    let upstream_cfg = up_arc.clone();
                    tokio::spawn(async move {
                        let _g = guard;
                        handle_client(client, upstream_cfg).await;
                    });
                }
            }
        }
    });

    map.insert(
        key,
        BridgeEntry {
            listener: listener_task,
            url: url.clone(),
            active,
            last_ms,
            shutdown,
        },
    );
    url
}

async fn write_refuse(client: &mut TcpStream, status: &str) {
    let msg = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    let _ = client.write_all(msg.as_bytes()).await;
    let _ = client.shutdown().await;
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn handle_client(mut client: TcpStream, up: Arc<SocksUpstream>) {
    let _ = client.set_nodelay(true);
    let mut head = Vec::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&head) {
            break pos;
        }
        if head.len() > HEADER_LIMIT {
            write_refuse(&mut client, "431 Request Header Fields Too Large").await;
            return;
        }
        match client.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&tmp[..n]),
        }
    };
    let header_bytes = &head[..header_end];
    let rest = &head[header_end + 4..];
    let text = String::from_utf8_lossy(header_bytes);
    let mut lines = text.split("\r\n");
    let Some(req_line) = lines.next() else {
        write_refuse(&mut client, "400 Bad Request").await;
        return;
    };
    let mut parts = req_line.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        write_refuse(&mut client, "400 Bad Request").await;
        return;
    };

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some(colon) = target.rfind(':') else {
            write_refuse(&mut client, "400 Bad Request").await;
            return;
        };
        let host = target[..colon]
            .trim_start_matches('[')
            .trim_end_matches(']');
        let Ok(port) = target[colon + 1..].parse::<u16>() else {
            write_refuse(&mut client, "400 Bad Request").await;
            return;
        };
        if host.is_empty() || port == 0 {
            write_refuse(&mut client, "400 Bad Request").await;
            return;
        }
        let Ok(mut upstream) = socks_connect(&up, host, port, HANDSHAKE_TIMEOUT).await else {
            write_refuse(&mut client, "502 Bad Gateway").await;
            return;
        };
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        if !rest.is_empty() && upstream.write_all(rest).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        return;
    }

    let Ok(url) = reqwest::Url::parse(target) else {
        write_refuse(&mut client, "400 Bad Request").await;
        return;
    };
    if url.scheme() != "http" {
        write_refuse(&mut client, "400 Bad Request").await;
        return;
    }
    let Some(raw_host) = url.host_str() else {
        write_refuse(&mut client, "400 Bad Request").await;
        return;
    };
    let host = raw_host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port().unwrap_or(80);
    let Ok(mut upstream) = socks_connect(&up, host, port, HANDSHAKE_TIMEOUT).await else {
        write_refuse(&mut client, "502 Bad Gateway").await;
        return;
    };

    let mut path_q = url.path().to_owned();
    if let Some(q) = url.query() {
        path_q.push('?');
        path_q.push_str(q);
    }
    let mut fwd = String::with_capacity(header_bytes.len() + 64);
    fwd.push_str(method);
    fwd.push(' ');
    fwd.push_str(&path_q);
    fwd.push(' ');
    fwd.push_str(version);
    fwd.push_str("\r\n");
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-")
            || lower.starts_with("connection:")
            || lower.starts_with("keep-alive:")
        {
            continue;
        }
        fwd.push_str(line);
        fwd.push_str("\r\n");
    }
    fwd.push_str("Connection: close\r\n\r\n");
    if upstream.write_all(fwd.as_bytes()).await.is_err() {
        return;
    }
    if !rest.is_empty() && upstream.write_all(rest).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

pub async fn socks_connect(
    up: &SocksUpstream,
    host: &str,
    port: u16,
    timeout_dur: Duration,
) -> Result<TcpStream, String> {
    let fut = if up.version == 4 {
        socks4_connect(up, host, port)
    } else {
        return tokio::time::timeout(timeout_dur, socks5_connect(up, host, port))
            .await
            .map_err(|_| {
                format!(
                    "SOCKS5 {}:{} timed out after {}ms",
                    up.host,
                    up.port,
                    timeout_dur.as_millis()
                )
            })?;
    };
    tokio::time::timeout(timeout_dur, fut)
        .await
        .map_err(|_| {
            format!(
                "SOCKS4 {}:{} timed out after {}ms",
                up.host,
                up.port,
                timeout_dur.as_millis()
            )
        })?
}

async fn socks5_connect(up: &SocksUpstream, host: &str, port: u16) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect((up.host.as_str(), up.port))
        .await
        .map_err(|e| format!("SOCKS5 connect error: {e}"))?;
    let _ = stream.set_nodelay(true);

    let has_user = up.username.as_deref().is_some_and(|u| !u.is_empty());
    let greeting: &[u8] = if has_user {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    stream
        .write_all(greeting)
        .await
        .map_err(|e| format!("SOCKS5 greeting failed: {e}"))?;

    let mut chosen = [0u8; 2];
    stream
        .read_exact(&mut chosen)
        .await
        .map_err(|_| "SOCKS5 connection closed during method selection".to_owned())?;
    if chosen[0] != 0x05 {
        return Err("Not a SOCKS5 server".to_owned());
    }
    match chosen[1] {
        0x00 => {}
        0x02 if has_user => {
            let user = up.username.as_deref().unwrap_or("").as_bytes();
            let pass = up.password.as_deref().unwrap_or("").as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err("SOCKS5 credentials exceed 255 bytes".to_owned());
            }
            let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
            auth.push(0x01);
            auth.push(user.len() as u8);
            auth.extend_from_slice(user);
            auth.push(pass.len() as u8);
            auth.extend_from_slice(pass);
            stream
                .write_all(&auth)
                .await
                .map_err(|e| format!("SOCKS5 auth write failed: {e}"))?;
            let mut auth_rep = [0u8; 2];
            stream
                .read_exact(&mut auth_rep)
                .await
                .map_err(|_| "SOCKS5 connection closed during auth".to_owned())?;
            if auth_rep[1] != 0x00 {
                return Err("SOCKS5 username/password rejected".to_owned());
            }
        }
        other => {
            return Err(format!(
                "SOCKS5 server refused every authentication method ({other})"
            ));
        }
    }

    let mut req = Vec::with_capacity(7 + host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        req.push(0x01);
        req.extend_from_slice(&v4.octets());
    } else if let Ok(v6) = host.parse::<Ipv6Addr>() {
        req.push(0x04);
        req.extend_from_slice(&v6.octets());
    } else {
        let hbytes = host.as_bytes();
        if hbytes.len() > 255 {
            return Err("SOCKS5 destination hostname too long".to_owned());
        }
        req.push(0x03);
        req.push(hbytes.len() as u8);
        req.extend_from_slice(hbytes);
    }
    req.extend_from_slice(&port.to_be_bytes());
    stream
        .write_all(&req)
        .await
        .map_err(|e| format!("SOCKS5 connect write failed: {e}"))?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|_| "SOCKS5 connection closed during connect reply".to_owned())?;
    if head[1] != 0x00 {
        return Err(format!(
            "SOCKS5 connect to {host}:{port} failed: {}",
            socks5_reply_name(head[1])
        ));
    }
    let tail_len = match head[3] {
        0x01 => 6,
        0x04 => 18,
        0x03 => {
            let mut len_buf = [0u8; 1];
            stream
                .read_exact(&mut len_buf)
                .await
                .map_err(|_| "SOCKS5 reply truncated".to_owned())?;
            len_buf[0] as usize + 2
        }
        _ => return Err("SOCKS5 reply has an unknown address type".to_owned()),
    };
    let mut discard = vec![0u8; tail_len];
    stream
        .read_exact(&mut discard)
        .await
        .map_err(|_| "SOCKS5 reply truncated".to_owned())?;
    Ok(stream)
}

fn is_valid_socks4a_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() {
        return false;
    }
    trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

async fn socks4_connect(up: &SocksUpstream, host: &str, port: u16) -> Result<TcpStream, String> {
    let user = up.username.as_deref().unwrap_or("");
    let pass = up.password.as_deref().unwrap_or("");
    if host.is_empty()
        || port == 0
        || host.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || user.bytes().any(|b| b == 0)
        || pass.bytes().any(|b| b == 0)
    {
        return Err("Invalid SOCKS4 destination or user id".to_owned());
    }
    if host.parse::<Ipv6Addr>().is_ok() || host.contains(['[', ']', ':']) {
        return Err("SOCKS4 does not support IPv6 destinations".to_owned());
    }
    let parsed_v4 = host.parse::<Ipv4Addr>().ok();
    if up.remote_dns
        && ((host.bytes().all(|b| b.is_ascii_digit() || b == b'.') && parsed_v4.is_none())
            || parsed_v4.is_some_and(|ip| {
                let o = ip.octets();
                o[0] == 0 && o[1] == 0 && o[2] == 0 && o[3] > 0
            }))
    {
        return Err("Unsupported SOCKS4a IPv4 destination".to_owned());
    }
    let remote = up.remote_dns && parsed_v4.is_none();
    if remote && !is_valid_socks4a_host(host) {
        return Err("Invalid SOCKS4a hostname".to_owned());
    }
    let ip: Ipv4Addr = if remote {
        Ipv4Addr::new(0, 0, 0, 1)
    } else if let Some(v4) = parsed_v4 {
        v4
    } else {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("SOCKS4 DNS lookup failed: {e}"))?
            .find_map(|addr| match addr {
                std::net::SocketAddr::V4(v4) => Some(*v4.ip()),
                std::net::SocketAddr::V6(_) => None,
            })
            .ok_or_else(|| "SOCKS4 DNS lookup returned no IPv4 address".to_owned())?
    };

    let mut req = Vec::with_capacity(10 + user.len() + host.len());
    req.push(0x04);
    req.push(0x01);
    req.extend_from_slice(&port.to_be_bytes());
    req.extend_from_slice(&ip.octets());
    req.extend_from_slice(user.as_bytes());
    req.push(0x00);
    if remote {
        req.extend_from_slice(host.as_bytes());
        req.push(0x00);
    }

    let mut stream = TcpStream::connect((up.host.as_str(), up.port))
        .await
        .map_err(|e| format!("SOCKS4 connect error: {e}"))?;
    let _ = stream.set_nodelay(true);
    stream
        .write_all(&req)
        .await
        .map_err(|e| format!("SOCKS4 write failed: {e}"))?;
    let mut rep = [0u8; 8];
    stream
        .read_exact(&mut rep)
        .await
        .map_err(|_| "SOCKS4 connection closed during handshake".to_owned())?;
    if rep[1] != 0x5a {
        return Err(format!(
            "SOCKS4 connect to {host}:{port} was refused (code {})",
            rep[1]
        ));
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_socks_url_variants() {
        let s5 = parse_socks_url("socks5://127.0.0.1:47100").unwrap();
        assert_eq!(s5.version, 5);
        assert!(!s5.remote_dns);
        assert_eq!(s5.host, "127.0.0.1");
        assert_eq!(s5.port, 47100);
        assert_eq!(s5.username, None);

        let s5h = parse_socks_url("socks5h://user%40a:p%3Ass@[::1]:1081").unwrap();
        assert_eq!(s5h.version, 5);
        assert_eq!(s5h.host, "::1");
        assert_eq!(s5h.port, 1081);
        assert_eq!(s5h.username.as_deref(), Some("user@a"));
        assert_eq!(s5h.password.as_deref(), Some("p:ss"));

        let s4a = parse_socks_url("socks4a://alice@proxy.example").unwrap();
        assert_eq!(s4a.version, 4);
        assert!(s4a.remote_dns);
        assert_eq!(s4a.host, "proxy.example");
        assert_eq!(s4a.port, 1080);
        assert_eq!(s4a.username.as_deref(), Some("alice"));

        assert!(parse_socks_url("http://127.0.0.1:8080").is_none());
        assert!(parse_socks_url("https://example.com").is_none());
        assert!(parse_socks_url("").is_none());
        assert_eq!(
            bridge_socks_url("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
    }

    async fn spawn_mock_http_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.starts_with("GET /geo ") {
                        r#"{"countryCode":"GB","timezone":"Europe/London"}"#
                    } else {
                        "tunnel-ok"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        port
    }

    async fn spawn_mock_socks5_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut g = [0u8; 2];
                    if client.read_exact(&mut g).await.is_err() || g[0] != 0x05 {
                        return;
                    }
                    let mut methods = vec![0u8; g[1] as usize];
                    if client.read_exact(&mut methods).await.is_err() {
                        return;
                    }
                    let _ = client.write_all(&[0x05, 0x00]).await;
                    let mut h = [0u8; 4];
                    if client.read_exact(&mut h).await.is_err() || h[0] != 0x05 || h[1] != 0x01 {
                        return;
                    }
                    let host = match h[3] {
                        0x01 => {
                            let mut ip = [0u8; 4];
                            client.read_exact(&mut ip).await.unwrap();
                            Ipv4Addr::from(ip).to_string()
                        }
                        0x03 => {
                            let mut l = [0u8; 1];
                            client.read_exact(&mut l).await.unwrap();
                            let mut name = vec![0u8; l[0] as usize];
                            client.read_exact(&mut name).await.unwrap();
                            String::from_utf8_lossy(&name).into_owned()
                        }
                        _ => return,
                    };
                    let mut p = [0u8; 2];
                    client.read_exact(&mut p).await.unwrap();
                    let dest_port = u16::from_be_bytes(p);
                    let Ok(mut upstream) = TcpStream::connect((host.as_str(), dest_port)).await
                    else {
                        let _ = client
                            .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                            .await;
                        return;
                    };
                    let _ = client
                        .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                        .await;
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn bridge_http_and_connect_via_mock_socks5() {
        let http_port = spawn_mock_http_server().await;
        let socks_port = spawn_mock_socks5_server().await;
        let socks_url = format!("socks5://127.0.0.1:{socks_port}");

        let bridge1 = bridge_socks_url(&socks_url);
        let bridge2 = bridge_socks_url(&socks_url);
        assert!(bridge1.starts_with("http://127.0.0.1:"));
        assert_eq!(bridge1, bridge2);
        let bridge_port: u16 = bridge1.rsplit(':').next().unwrap().parse().unwrap();

        // 1. Absolute-form HTTP request (mirrors Python urllib.request used by fingerprint.py).
        let mut c1 = TcpStream::connect(("127.0.0.1", bridge_port))
            .await
            .unwrap();
        let req1 = format!(
            "GET http://127.0.0.1:{http_port}/geo HTTP/1.1\r\nHost: 127.0.0.1:{http_port}\r\nProxy-Connection: keep-alive\r\n\r\n"
        );
        c1.write_all(req1.as_bytes()).await.unwrap();
        let mut out1 = String::new();
        c1.read_to_string(&mut out1).await.unwrap();
        assert!(out1.contains("200 OK"), "unexpected resp: {out1}");
        assert!(out1.contains(r#""countryCode":"GB""#), "unexpected body: {out1}");

        // 2. CONNECT tunnel request.
        let mut c2 = TcpStream::connect(("127.0.0.1", bridge_port))
            .await
            .unwrap();
        let req2 = format!("CONNECT 127.0.0.1:{http_port} HTTP/1.1\r\nHost: 127.0.0.1:{http_port}\r\n\r\n");
        c2.write_all(req2.as_bytes()).await.unwrap();
        let mut resp_head = Vec::new();
        let mut b = [0u8; 1];
        while !resp_head.ends_with(b"\r\n\r\n") {
            c2.read_exact(&mut b).await.unwrap();
            resp_head.push(b[0]);
        }
        assert!(String::from_utf8_lossy(&resp_head).starts_with("HTTP/1.1 200"));
        c2.write_all(b"GET /tunnel HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out2 = String::new();
        c2.read_to_string(&mut out2).await.unwrap();
        assert!(out2.contains("tunnel-ok"), "unexpected tunnel resp: {out2}");
    }
}

#[cfg(test)]
#[path = "socks_wire_tests.rs"]
mod wire_tests;
