//! Shared native Rust runtime helpers for external VPN helpers
//! (`usque` / WARP, `psiphon-tunnel-core` / Psiphon, and `wireproxy` / Surfshark):
//! free loopback port selection, SOCKS5 liveness & trace probing, managed route lifecycle,
//! bundle discovery, `hide_window`, and RFC 7748 Curve25519 public key derivation.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::collections::HashSet;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone, Default)]
pub struct EgressInfo {
    pub ip: String,
    pub colo: String,
    pub warp: String,
    pub loc: String,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(windows)]
pub fn hide_window(cmd: &mut tokio::process::Command) {
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
pub fn hide_window(_cmd: &mut tokio::process::Command) {}

pub fn free_port(from: u16, avoid: &HashSet<u16>) -> Result<u16, String> {
    select_port(from, avoid, |port| TcpListener::bind(("127.0.0.1", port)).is_ok())
}

pub(super) fn select_port(
    from: u16,
    avoid: &HashSet<u16>,
    available: impl Fn(u16) -> bool,
) -> Result<u16, String> {
    let end = from.saturating_add(299);
    for port in from.max(1)..=end {
        if avoid.contains(&port) {
            continue;
        }
        if available(port) {
            return Ok(port);
        }
    }
    Err(format!(
        "No free local port was found from {from} up. Free one or choose another SOCKS port."
    ))
}

/// Verifies that a local SOCKS5 proxy accepts a no-auth handshake (`05 01 00` -> `05 00`).
pub async fn socks5_alive(port: u16, timeout_ms: u64) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let dur = Duration::from_millis(timeout_ms);
    let Ok(Ok(mut stream)) = tokio::time::timeout(dur, tokio::net::TcpStream::connect(addr)).await
    else {
        return false;
    };
    if tokio::time::timeout(dur, stream.write_all(&[0x05, 0x01, 0x00]))
        .await
        .ok()
        .and_then(Result::ok)
        .is_none()
    {
        return false;
    }
    let mut buf = [0u8; 2];
    matches!(
        tokio::time::timeout(dur, stream.read_exact(&mut buf)).await,
        Ok(Ok(_)) if buf == [0x05, 0x00]
    )
}

/// Sends a trace request directly (`None`) or through `proxy_url` (`Some(...)`) to learn the real exit IP.
/// Falls back once to `api.ipify.org` if Cloudflare trace fails or omits `ip`.
pub async fn trace_via_proxy_url(proxy_url: Option<&str>, timeout_ms: u64) -> Option<EgressInfo> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(timeout_ms));
    if let Some(url) = proxy_url.filter(|s| !s.trim().is_empty()) {
        let proxy = reqwest::Proxy::all(url).ok()?;
        builder = builder.proxy(proxy);
    }
    let client = builder.build().ok()?;
    let url = std::env::var("POLYGATE_WARP_TRACE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://1.1.1.1/cdn-cgi/trace".to_owned());
    if let Ok(resp) = client
        .get(&url)
        .header("user-agent", "curl/8.0")
        .send()
        .await
        && resp.status().is_success()
        && let Ok(text) = resp.text().await
    {
        let mut info = EgressInfo::default();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "ip" => info.ip = val.to_owned(),
                    "colo" => info.colo = val.to_owned(),
                    "warp" => info.warp = val.to_owned(),
                    "loc" => info.loc = val.to_owned(),
                    _ => {}
                }
            }
        }
        if !info.ip.is_empty() {
            return Some(info);
        }
    }
    let resp = client
        .get("https://api.ipify.org")
        .header("user-agent", "curl/8.0")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let ip = resp.text().await.ok()?.trim().to_owned();
    if ip.parse::<std::net::IpAddr>().is_ok() {
        Some(EgressInfo {
            ip,
            ..Default::default()
        })
    } else {
        None
    }
}

/// Sends a trace request through `socks5h://127.0.0.1:{port}` to learn the real exit IP.
pub async fn trace_via_socks(port: u16, timeout_ms: u64) -> Option<EgressInfo> {
    let proxy_url = format!("socks5h://127.0.0.1:{port}");
    trace_via_proxy_url(Some(&proxy_url), timeout_ms).await
}

/// Resolves an executable file by name from `PATH`.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
        #[cfg(windows)]
        if !name.to_ascii_lowercase().ends_with(".exe") {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

/// Clears stale cooldown/limit markers on a managed route after a successful connect or IP rotation.
pub fn clear_route_limits(state_dir: &Path, route_id: &str) {
    let _ = crate::storage::update_settings(state_dir, |settings| {
        if let Some(obj) = settings
            .get_mut("routes")
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.iter_mut().find(|r| r.get("id").and_then(Value::as_str) == Some(route_id)))
            .and_then(Value::as_object_mut)
        {
            obj.insert("cooldownUntil".into(), json!(0));
            obj.insert("failures".into(), json!(0));
            obj.insert("opened".into(), json!(0));
            obj.remove("exhaustedUntil");
            if matches!(obj.get("status").and_then(Value::as_str), Some("used-up" | "limited")) {
                obj.remove("status");
            }
        }
        Ok::<_, ()>(())
    });
}

/// Keeps a managed VPN route (`warp`, `psiphon`, `surfshark`) synchronized in vault settings.
pub fn ensure_managed_route(
    state_dir: &Path,
    route_id: &str,
    name: &str,
    url: &str,
    enabled: bool,
    explicit_stop: bool,
) {
    let _ = crate::storage::update_settings(state_dir, |settings| {
        let Some(root) = settings.as_object_mut() else {
            return Ok::<_, ()>(());
        };
        let routes_val = root.entry("routes").or_insert_with(|| json!([]));
        let Some(routes) = routes_val.as_array_mut() else {
            return Ok(());
        };
        if let Some(pos) = routes
            .iter()
            .position(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        {
            if let Some(obj) = routes[pos].as_object_mut() {
                obj.insert("url".into(), json!(url));
                if route_id == "warp" {
                    obj.insert("kind".into(), json!("warp"));
                    if explicit_stop {
                        obj.insert("exhaustedUntil".into(), json!(0));
                        obj.insert("status".into(), json!(""));
                    }
                }
                if obj.get("enabled").and_then(Value::as_bool) != Some(enabled) {
                    obj.insert("enabled".into(), json!(enabled));
                    if enabled {
                        obj.insert("cooldownUntil".into(), json!(0));
                        obj.insert("failures".into(), json!(0));
                        obj.insert("opened".into(), json!(0));
                        obj.remove("exhaustedUntil");
                    }
                }
            }
        } else if enabled {
            routes.push(json!({
                "id": route_id,
                "name": name,
                "kind": if route_id == "warp" { "warp" } else { "proxy" },
                "url": url,
                "enabled": true,
                "models": [],
                "managed": true,
            }));
        }

        let managed_choice = root
            .get("managedChoice")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let current_route = root
            .get("routeId")
            .and_then(Value::as_str)
            .unwrap_or("direct")
            .to_owned();

        if enabled && managed_choice.as_deref() == Some(route_id) {
            root.insert("routeId".into(), json!(route_id));
            root.remove("managedChoice");
        } else if !enabled && explicit_stop && current_route == route_id {
            let prev = root
                .get("previousRouteId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let is_on = |cand: &str| {
                cand != route_id
                    && root
                        .get("routes")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| {
                            arr.iter().any(|r| {
                                r.get("id").and_then(Value::as_str) == Some(cand)
                                    && r.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                            })
                        })
            };
            let fallback = prev
                .filter(|p| is_on(p))
                .or_else(|| is_on("direct").then(|| "direct".to_owned()))
                .or_else(|| {
                    root.get("routes")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter().find_map(|r| {
                                let id = r.get("id").and_then(Value::as_str)?;
                                (id != route_id
                                    && r.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                                .then(|| id.to_owned())
                            })
                        })
                });
            if let Some(to) = fallback {
                root.insert("managedChoice".into(), json!(route_id));
                root.insert("routeId".into(), json!(to));
            }
        }
        Ok(())
    });
}

fn candidate_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(app) = std::env::var_os("POLYGATE_APP_DIR") {
        roots.push(PathBuf::from(app));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.to_path_buf());
        for anc in dir.ancestors().skip(1).take(8) {
            if anc.join("resources").is_dir() {
                roots.push(anc.to_path_buf());
                break;
            }
        }
    }
    if cfg!(debug_assertions)
        && let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent()
        && repo.join("resources").is_dir()
    {
        roots.push(repo.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join("resources").is_dir()
    {
        roots.push(cwd);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("PolyGate-v2"));
    }
    roots
}

pub(super) fn psiphon_names(windows: bool, arch: &str) -> &'static [&'static str] {
    if windows {
        return &[
            "psiphon-tunnel-core-windows-i686.exe",
            "psiphon-tunnel-core-windows-amd64.exe",
            "psiphon-tunnel-core.exe",
        ];
    }
    match arch {
        "x86_64" => &["psiphon-tunnel-core-linux-amd64", "psiphon-tunnel-core"],
        "aarch64" => &["psiphon-tunnel-core-linux-arm64", "psiphon-tunnel-core"],
        _ => &["psiphon-tunnel-core"],
    }
}

#[test]
fn psiphon_names_match_linux_architecture() {
    for (arch, suffix) in [("aarch64", "arm64"), ("x86_64", "amd64")] {
        let names = psiphon_names(false, arch);
        assert_eq!(names[0], format!("psiphon-tunnel-core-linux-{suffix}"));
        assert_eq!(names[1..], ["psiphon-tunnel-core"]);
    }
}

/// Locates the Psiphon bundle (`core` executable + folder containing `psiphon.json` & `server-list.dat`).
pub fn find_psiphon_bundle() -> Option<(PathBuf, PathBuf)> {
    let names = psiphon_names(cfg!(windows), std::env::consts::ARCH);
    let mut dirs = Vec::new();
    if let Some(env_dir) = std::env::var_os("POLYGATE_PSIPHON_DIR") {
        dirs.push(PathBuf::from(env_dir));
    }
    for root in candidate_roots() {
        dirs.push(root.join("psiphon"));
        dirs.push(root.join("resources").join("psiphon"));
    }
    for folder in dirs {
        if !folder.join("psiphon.json").is_file() || !folder.join("server-list.dat").is_file() {
            continue;
        }
        for name in names {
            let core = folder.join(name);
            if core.is_file() {
                return Some((core, folder));
            }
        }
    }
    None
}

pub fn find_wireproxy() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("POLYGATE_SURFSHARK_DIR") {
        let dir = PathBuf::from(env_dir);
        for name in [
            "wireproxy-windows-amd64.exe",
            "wireproxy.exe",
            "wireproxy-linux-amd64",
            "wireproxy-linux-arm64",
            "wireproxy",
        ] {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    super::native_vpn_live::find_binary(super::native_vpn_live::binary_name("surfshark"))
}

#[cfg(test)]
pub fn find_usque(configured: Option<&str>) -> Option<PathBuf> {
    super::native_warp::resolve_usque(configured).ok()
}

// --- Pure-Rust RFC 7748 Curve25519 (X25519) public key derivation for WireGuard keys ---

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn is_valid_wg_key(input: &str) -> bool {
    let b = input.trim().as_bytes();
    if b.len() != 44 || b[43] != b'=' {
        return false;
    }
    let body_ok = b[..42]
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/');
    let last_ok = matches!(
        b[42],
        b'A' | b'E'
            | b'I'
            | b'M'
            | b'Q'
            | b'U'
            | b'Y'
            | b'c'
            | b'g'
            | b'k'
            | b'o'
            | b's'
            | b'w'
            | b'0'
            | b'4'
            | b'8'
    );
    body_ok && last_ok
}

fn b64_decode_32(input: &str) -> Result<[u8; 32], &'static str> {
    if !is_valid_wg_key(input) {
        return Err("invalid_wireguard_key");
    }
    let bytes = input.trim().as_bytes();
    let val = |b: u8| -> Result<u32, &'static str> {
        match b {
            b'A'..=b'Z' => Ok((b - b'A') as u32),
            b'a'..=b'z' => Ok((b - b'a' + 26) as u32),
            b'0'..=b'9' => Ok((b - b'0' + 52) as u32),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid_wireguard_key"),
        }
    };
    let mut out = [0u8; 32];
    let mut oi = 0usize;
    for chunk in bytes.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = val(chunk[2])?;
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3])? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out[oi] = ((n >> 16) & 0xff) as u8;
        oi += 1;
        if oi < 32 {
            out[oi] = ((n >> 8) & 0xff) as u8;
            oi += 1;
        }
        if oi < 32 {
            out[oi] = (n & 0xff) as u8;
            oi += 1;
        }
    }
    Ok(out)
}

fn b64_encode_32(raw: &[u8; 32]) -> String {
    let mut out = String::with_capacity(44);
    for chunk in raw.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_STD[((n >> 18) & 63) as usize] as char);
        out.push(B64_STD[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_STD[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_STD[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Field element mod 2^255 - 19 represented in 5 × 51-bit limbs.
type Fe = [u64; 5];
const MASK51: u64 = (1u64 << 51) - 1;
const TWO_P0: u64 = ((1u64 << 51) - 19) * 2;
const TWO_P1: u64 = ((1u64 << 51) - 1) * 2;

fn fe_add(a: &Fe, b: &Fe) -> Fe {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3], a[4] + b[4]]
}

fn fe_sub(a: &Fe, b: &Fe) -> Fe {
    fe_reduce([
        a[0] + TWO_P0 - b[0],
        a[1] + TWO_P1 - b[1],
        a[2] + TWO_P1 - b[2],
        a[3] + TWO_P1 - b[3],
        a[4] + TWO_P1 - b[4],
    ])
}

fn fe_reduce(mut h: Fe) -> Fe {
    for _ in 0..2 {
        let c0 = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c0;
        let c1 = h[1] >> 51;
        h[1] &= MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= MASK51;
        h[4] += c3;
        let c4 = h[4] >> 51;
        h[4] &= MASK51;
        h[0] += c4 * 19;
    }
    h
}

fn fe_mul(a: &Fe, b: &Fe) -> Fe {
    let a = [
        a[0] as u128,
        a[1] as u128,
        a[2] as u128,
        a[3] as u128,
        a[4] as u128,
    ];
    let b = [
        b[0] as u128,
        b[1] as u128,
        b[2] as u128,
        b[3] as u128,
        b[4] as u128,
    ];
    let b1_19 = b[1] * 19;
    let b2_19 = b[2] * 19;
    let b3_19 = b[3] * 19;
    let b4_19 = b[4] * 19;

    let mut t0 = a[0] * b[0] + a[1] * b4_19 + a[2] * b3_19 + a[3] * b2_19 + a[4] * b1_19;
    let mut t1 = a[0] * b[1] + a[1] * b[0] + a[2] * b4_19 + a[3] * b3_19 + a[4] * b2_19;
    let mut t2 = a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b4_19 + a[4] * b3_19;
    let mut t3 = a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b4_19;
    let mut t4 = a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0];

    t1 += t0 >> 51;
    t0 &= MASK51 as u128;
    t2 += t1 >> 51;
    t1 &= MASK51 as u128;
    t3 += t2 >> 51;
    t2 &= MASK51 as u128;
    t4 += t3 >> 51;
    t3 &= MASK51 as u128;
    t0 += (t4 >> 51) * 19;
    t4 &= MASK51 as u128;
    t1 += t0 >> 51;
    t0 &= MASK51 as u128;

    [t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64]
}

fn fe_sq(a: &Fe) -> Fe {
    fe_mul(a, a)
}

fn fe_inv(z: &Fe) -> Fe {
    let z2 = fe_sq(z);
    let z9 = fe_mul(&fe_sq(&fe_sq(&z2)), z);
    let z11 = fe_mul(&z9, &z2);
    let mut t0 = fe_mul(&fe_sq(&z11), &z9);
    let mut t1 = t0;
    for _ in 0..5 {
        t1 = fe_sq(&t1);
    }
    t0 = fe_mul(&t1, &t0);
    t1 = t0;
    for _ in 0..10 {
        t1 = fe_sq(&t1);
    }
    let t2 = fe_mul(&t1, &t0);
    t1 = t2;
    for _ in 0..20 {
        t1 = fe_sq(&t1);
    }
    t1 = fe_mul(&t1, &t2);
    for _ in 0..10 {
        t1 = fe_sq(&t1);
    }
    t0 = fe_mul(&t1, &t0);
    t1 = t0;
    for _ in 0..50 {
        t1 = fe_sq(&t1);
    }
    let t2 = fe_mul(&t1, &t0);
    t1 = t2;
    for _ in 0..100 {
        t1 = fe_sq(&t1);
    }
    t1 = fe_mul(&t1, &t2);
    for _ in 0..50 {
        t1 = fe_sq(&t1);
    }
    t0 = fe_mul(&t1, &t0);
    for _ in 0..5 {
        t0 = fe_sq(&t0);
    }
    fe_mul(&t0, &z11)
}

fn fe_to_bytes(h: &Fe) -> [u8; 32] {
    let mut t = fe_reduce(*h);
    let mut q = (t[0] + 19) >> 51;
    q = (t[1] + q) >> 51;
    q = (t[2] + q) >> 51;
    q = (t[3] + q) >> 51;
    q = (t[4] + q) >> 51;
    t[0] += 19 * q;
    let c0 = t[0] >> 51;
    t[0] &= MASK51;
    t[1] += c0;
    let c1 = t[1] >> 51;
    t[1] &= MASK51;
    t[2] += c1;
    let c2 = t[2] >> 51;
    t[2] &= MASK51;
    t[3] += c2;
    let c3 = t[3] >> 51;
    t[3] &= MASK51;
    t[4] = (t[4] + c3) & MASK51;

    let mut out = [0u8; 32];
    let w0 = t[0] | (t[1] << 51);
    let w1 = (t[1] >> 13) | (t[2] << 38);
    let w2 = (t[2] >> 26) | (t[3] << 25);
    let w3 = (t[3] >> 39) | (t[4] << 12);
    out[0..8].copy_from_slice(&w0.to_le_bytes());
    out[8..16].copy_from_slice(&w1.to_le_bytes());
    out[16..24].copy_from_slice(&w2.to_le_bytes());
    out[24..32].copy_from_slice(&w3.to_le_bytes());
    out
}

fn cswap(swap: u64, a: &mut Fe, b: &mut Fe) {
    let mask = 0u64.wrapping_sub(swap);
    for i in 0..5 {
        let diff = mask & (a[i] ^ b[i]);
        a[i] ^= diff;
        b[i] ^= diff;
    }
}

/// Derives the base64 WireGuard (Curve25519 / X25519) public key from a base64 private key.
pub fn derive_x25519_public_key(private_b64: &str) -> Result<String, &'static str> {
    let mut k = b64_decode_32(private_b64)?;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;

    let x1: Fe = [9, 0, 0, 0, 0];
    let mut x2: Fe = [1, 0, 0, 0, 0];
    let mut z2: Fe = [0, 0, 0, 0, 0];
    let mut x3: Fe = x1;
    let mut z3: Fe = [1, 0, 0, 0, 0];
    let a24: Fe = [121_665, 0, 0, 0, 0];

    let mut swap = 0u64;
    for t in (0..255).rev() {
        let kt = ((k[t >> 3] >> (t & 7)) & 1) as u64;
        swap ^= kt;
        cswap(swap, &mut x2, &mut x3);
        cswap(swap, &mut z2, &mut z3);
        swap = kt;

        let a = fe_add(&x2, &z2);
        let aa = fe_sq(&a);
        let b = fe_sub(&x2, &z2);
        let bb = fe_sq(&b);
        let e = fe_sub(&aa, &bb);
        let c = fe_add(&x3, &z3);
        let d = fe_sub(&x3, &z3);
        let da = fe_mul(&d, &a);
        let cb = fe_mul(&c, &b);
        x3 = fe_sq(&fe_add(&da, &cb));
        z3 = fe_mul(&x1, &fe_sq(&fe_sub(&da, &cb)));
        x2 = fe_mul(&aa, &bb);
        z2 = fe_mul(&e, &fe_add(&aa, &fe_mul(&a24, &e)));
    }
    cswap(swap, &mut x2, &mut x3);
    cswap(swap, &mut z2, &mut z3);
    let pub_fe = fe_mul(&x2, &fe_inv(&z2));
    Ok(b64_encode_32(&fe_to_bytes(&pub_fe)))
}

/// Returns active spent-until timestamp (ms) for an exit IP from `settings[section].spent`.
pub fn spent_until_for(settings: &Value, section: &str, ip: &str, now_ms: u64) -> u64 {
    if ip.is_empty() {
        return 0;
    }
    settings
        .get(section)
        .and_then(|s| s.get("spent"))
        .and_then(|m| m.get(ip))
        .and_then(Value::as_u64)
        .filter(|&t| t > now_ms)
        .unwrap_or(0)
}

/// Counts active (unexpired) spent exit IPs under `settings[section].spent`.
pub fn spent_count_for(settings: &Value, section: &str, now_ms: u64) -> usize {
    settings
        .get(section)
        .and_then(|s| s.get("spent"))
        .and_then(Value::as_object)
        .map_or(0, |m| {
            m.values()
                .filter(|v| v.as_u64().is_some_and(|t| t > now_ms))
                .count()
        })
}

/// Returns active Kilo-limited-until timestamp (ms) for an exit IP from `settings[section].kiloSpent`.
pub fn kilo_until_for(settings: &Value, section: &str, ip: &str, now_ms: u64) -> u64 {
    if ip.is_empty() {
        return 0;
    }
    settings
        .get(section)
        .and_then(|s| s.get("kiloSpent"))
        .and_then(|m| m.get(ip))
        .and_then(Value::as_u64)
        .filter(|&t| t > now_ms)
        .unwrap_or(0)
}

/// Marks an exit IP as spent (OpenCode Free daily limit) for `ttl_ms` (default 6h).
pub fn mark_spent(state_dir: &Path, section: &str, ip: &str, ttl_ms: u64, now_ms: u64) {
    if ip.is_empty() {
        return;
    }
    let until = now_ms.saturating_add(ttl_ms);
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(root) = s.as_object_mut()
            && let Some(sec) = root.entry(section).or_insert_with(|| json!({})).as_object_mut()
            && let Some(map) = sec.entry("spent").or_insert_with(|| json!({})).as_object_mut()
        {
            map.retain(|_, v| v.as_u64().is_some_and(|t| t > now_ms));
            map.insert(ip.to_owned(), json!(until));
        }
        Ok::<_, ()>(())
    });
}

/// Marks an exit IP as Kilo-limited for `ttl_ms` (default 1h).
pub fn mark_kilo_limited(state_dir: &Path, section: &str, ip: &str, ttl_ms: u64, now_ms: u64) {
    if ip.is_empty() {
        return;
    }
    let until = now_ms.saturating_add(ttl_ms);
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(root) = s.as_object_mut()
            && let Some(sec) = root.entry(section).or_insert_with(|| json!({})).as_object_mut()
            && let Some(map) = sec
                .entry("kiloSpent")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        {
            map.retain(|_, v| v.as_u64().is_some_and(|t| t > now_ms));
            map.insert(ip.to_owned(), json!(until));
        }
        Ok::<_, ()>(())
    });
}

/// Clears spent / Kilo-limited marks for an exit IP after a verified healthy reply.
pub fn clear_ip_marks(state_dir: &Path, section: &str, ip: &str) {
    if ip.is_empty() {
        return;
    }
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(sec) = s.get_mut(section).and_then(Value::as_object_mut) {
            if let Some(m) = sec.get_mut("spent").and_then(Value::as_object_mut) {
                m.remove(ip);
            }
            if let Some(m) = sec.get_mut("kiloSpent").and_then(Value::as_object_mut) {
                m.remove(ip);
            }
        }
        Ok::<_, ()>(())
    });
}

/// Which upstream service's per-IP allowance applies to an exit-group pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitScope {
    OpenCode,
    Kilo,
    Zai,
    Other,
}

impl ExitScope {
    pub fn for_provider(kind: &str, config: &serde_json::Value) -> Self {
        // A configured OpenCode server has its own credentials and limits.
        if kind == "opencode" && config["kind"] == "opencode"
            && config["baseUrl"].as_str().is_some_and(|url| !url.is_empty()) {
            return Self::Other;
        }
        Self::from_provider_kind(kind)
    }

    pub fn from_provider_kind(kind: &str) -> Self {
        match kind.trim().to_ascii_lowercase().as_str() {
            "free" | "opencode" | "" => Self::OpenCode,
            "kilo" => Self::Kilo,
            "zai" => Self::Zai,
            _ => Self::Other,
        }
    }
}

/// One chosen exit inside a multi-region VPN exit group (`surfshark` or `psiphon`).
#[derive(Debug, Clone)]
pub struct GroupExitPick {
    pub region: String,
    pub port: u16,
    pub exit_ip: String,
}

/// Returns true when `ip` is marked blocked for `scope` under `settings[section]`.
pub fn is_ip_blocked(
    settings: &Value,
    section: &str,
    ip: &str,
    scope: ExitScope,
    skip: bool,
    now_ms: u64,
) -> bool {
    if !skip || matches!(scope, ExitScope::Other | ExitScope::Zai) {
        return false;
    }
    match scope {
        ExitScope::OpenCode => spent_until_for(settings, section, ip, now_ms) > 0,
        ExitScope::Kilo => kilo_until_for(settings, section, ip, now_ms) > 0,
        ExitScope::Zai | ExitScope::Other => false,
    }
}

/// Clears only the mark for `scope` on `ip`, leaving the other scope's marks intact.
pub fn clear_scope_mark(state_dir: &Path, section: &str, ip: &str, scope: ExitScope) {
    if ip.is_empty() {
        return;
    }
    let key = match scope {
        ExitScope::OpenCode => "spent",
        ExitScope::Kilo => "kiloSpent",
        ExitScope::Zai | ExitScope::Other => return,
    };
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(m) = s
            .get_mut(section)
            .and_then(Value::as_object_mut)
            .and_then(|sec| sec.get_mut(key))
            .and_then(Value::as_object_mut)
        {
            m.remove(ip);
        }
        Ok::<_, ()>(())
    });
}

/// Restricts file permissions to owner read/write (`0o600`) on Unix.
pub fn restrict_file_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Reconciles stale managed VPN routes on boot (disabling any whose tunnels are not running).
pub fn reconcile_routes_on_boot(state_dir: &Path) {
    for (id, name, url) in [
        ("psiphon", "Psiphon", "psiphon://local"),
        ("surfshark", "Surfshark", "surfshark://local"),
        ("warp", "Cloudflare WARP", "socks5://127.0.0.1:40000"),
        ("tor", "Tor", "tor://local"),
        ("lantern", "Lantern", "lantern://local"),
        ("urnetwork", "URnetwork", "urnetwork://local"),
        ("mullvad", "Mullvad VPN", "mullvad://local"),
        ("windscribe", "Windscribe", "windscribe://local"),
    ] {
        let running = match id {
            "psiphon" => !super::native_psiphon::ready_regions_with_info().is_empty(),
            "surfshark" => !super::native_surfshark::ready_regions_with_info().is_empty(),
            "warp" => super::native_warp::is_running(),
            "tor" => super::native_tor::is_running(),
            "lantern" => super::native_lantern::is_running(),
            "urnetwork" => super::native_urnetwork::is_running(),
            "mullvad" | "windscribe" => super::native_vpn_clients::is_connected(id),
            _ => false,
        };
        if !running {
            ensure_managed_route(state_dir, id, name, url, false, false);
        }
    }
}

#[cfg(windows)]
fn vpn_job_handle() -> Option<usize> {
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    static JOB: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *JOB.get_or_init(|| {
        // SAFETY: null attributes create an unnamed, non-inheritable job handle kept open for the
        // process lifetime so Windows terminates bound VPN children on any exit or crash.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return None;
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: raw is a valid job handle and limits matches the documented struct layout/size.
        let ok = unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) != 0
        };
        if ok {
            Some(raw as usize)
        } else {
            None
        }
    })
}

/// Assigns a spawned VPN helper process to a process-lifetime Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so it cannot survive after `polygate-v2.exe` exits.
pub fn bind_child_to_job(child: &tokio::process::Child) {
    #[cfg(windows)]
    {
        if let (Some(job_raw), Some(child_raw)) = (vpn_job_handle(), child.raw_handle()) {
            // SAFETY: both handles are valid and owned by this process / child respectively.
            unsafe {
                let _ = windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                    job_raw as _,
                    child_raw as _,
                );
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = child;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpn_job_handle_initializes_cleanly() {
        #[cfg(windows)]
        assert!(vpn_job_handle().is_some());
        #[cfg(not(windows))]
        let _ = bind_child_to_job;
    }
}
