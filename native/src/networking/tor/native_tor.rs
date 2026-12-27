//! Native Rust Tor exit manager ported from `opencode-infinite` (`infinite-core/src/engine/tor_proxy.rs`).
//! Supports Tor Expert Bundle discovery & SHA-256-verified install, `torrc` generation with optional
//! GeoIP `ExitNodes`, cookie-authenticated control port rotation (`SETCONF ExcludeExitNodes`),
//! instant per-circuit SOCKS username isolation, and strict managed route sync.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use super::native_vpn_common::{
    EgressInfo, bind_child_to_job, clear_route_limits, ensure_managed_route, find_on_path,
    free_port, hide_window, trace_via_proxy_url,
};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};

pub const DEFAULT_SOCKS_PORT: u16 = 19050;
pub const DEFAULT_CONTROL_PORT: u16 = 19051;
const ROUTE_ID: &str = "tor";
const MAX_BURNED: usize = 128;

struct TorState {
    child: Option<Child>,
    socks_port: u16,
    control_port: u16,
    circuit: u64,
    egress: Option<EgressInfo>,
    burned: VecDeque<String>,
    busy: bool,
    state: String,
    last_error: String,
    #[cfg(test)]
    test_url: Option<String>,
}

impl Default for TorState {
    fn default() -> Self {
        Self {
            child: None,
            socks_port: DEFAULT_SOCKS_PORT,
            control_port: DEFAULT_CONTROL_PORT,
            circuit: 1,
            egress: None,
            burned: VecDeque::new(),
            busy: false,
            state: "disconnected".to_owned(),
            last_error: String::new(),
            #[cfg(test)]
            test_url: None,
        }
    }
}

fn state_lock() -> &'static Mutex<TorState> {
    static STATE: OnceLock<Mutex<TorState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(TorState::default()))
}

fn op_lock() -> &'static tokio::sync::Mutex<()> {
    static OP: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    OP.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn refresh_child_liveness(g: &mut TorState) {
    if g.state == "connected" {
        let alive = g
            .child
            .as_mut()
            .is_some_and(|c| c.try_wait().ok().flatten().is_none());
        if !alive {
            g.child = None;
            g.state = "disconnected".to_owned();
            g.egress = None;
        }
    }
}

pub fn current_ip() -> Option<String> {
    let mut g = state_lock().lock().ok()?;
    refresh_child_liveness(&mut g);
    g.egress.as_ref().map(|e| e.ip.clone()).filter(|s| !s.is_empty())
}

pub fn record_burned_current() {
    if let Ok(mut g) = state_lock().lock()
        && let Some(ip) = g.egress.as_ref().map(|e| e.ip.clone())
    {
        push_burned(&mut g.burned, &ip);
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn tor_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("tor")
}

fn cookie_path(state_dir: &Path) -> PathBuf {
    tor_dir(state_dir).join("control_auth_cookie")
}

pub fn tor_user(circuit: u64) -> String {
    format!("pg{circuit}")
}

pub fn build_socks_url(socks_port: u16, circuit: u64) -> String {
    format!("socks5h://{}:x@127.0.0.1:{socks_port}", tor_user(circuit))
}

/// Builds an isolated SOCKS5 URL for the Multi-IP Tor Auto-Pool (`IsolateSOCKSAuth`).
pub fn build_pool_socks_url(socks_port: u16, slot_seq: u64) -> String {
    format!("socks5h://pgpool{slot_seq}:x@127.0.0.1:{socks_port}")
}

/// Returns `(socks_port, control_port)` when the managed Tor daemon is alive and connected.
pub fn active_ports() -> Option<(u16, u16)> {
    let mut g = state_lock().lock().ok()?;
    refresh_child_liveness(&mut g);
    (g.state == "connected" && g.child.is_some()).then_some((g.socks_port, g.control_port))
}

/// Appends burned exit IPs to Tor's `ExcludeExitNodes` via the cookie-authenticated control port.
pub async fn exclude_burned_ips(state_dir: &Path, ips: &[String]) -> bool {
    let Some((control_port, excluded)) = state_lock().lock().ok().and_then(|mut g| {
        refresh_child_liveness(&mut g);
        for ip in ips {
            push_burned(&mut g.burned, ip);
        }
        (g.state == "connected" && g.child.is_some())
            .then(|| (g.control_port, format_excluded_nodes(&g.burned)))
    }) else {
        return false;
    };
    let cookie = cookie_path(state_dir);
    let exclude = if excluded.is_empty() {
        "SETCONF ExcludeExitNodes".to_owned()
    } else {
        format!("SETCONF ExcludeExitNodes={excluded}")
    };
    let reply = tokio::task::spawn_blocking(move || {
        let mut out = String::new();
        let auth = std::fs::read(&cookie)
            .map(|b| format!("AUTHENTICATE {}", hex_lower(&b)))
            .unwrap_or_else(|_| "AUTHENTICATE".to_owned());
        if let Ok(mut sock) = TcpStream::connect(("127.0.0.1", control_port)) {
            let _ = sock.set_read_timeout(Some(Duration::from_secs(8)));
            let _ = sock.write_all(format!("{auth}\r\n{exclude}\r\nQUIT\r\n").as_bytes());
            let _ = sock.read_to_string(&mut out);
        }
        out
    })
    .await
    .unwrap_or_default();
    reply.lines().filter(|l| l.starts_with("250 OK")).count() >= 2
}

pub fn geo_dir(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    for cand in [parent.parent().map(|p| p.join("data")), Some(parent.join("data"))] {
        if let Some(d) = cand
            && d.join("geoip").is_file()
        {
            return Some(d);
        }
    }
    None
}

pub fn find_tor(configured: Option<&str>, state_dir: &Path) -> Option<PathBuf> {
    if let Some(p) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Some(env_p) = std::env::var_os("POLYGATE_TOR_EXE") {
        let pb = PathBuf::from(env_p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for anc in dir.ancestors().take(6) {
            if cfg!(windows) {
                candidates.push(anc.join("resources").join("tor").join("Tor").join("tor.exe"));
                candidates.push(anc.join("resources").join("tor").join("tor.exe"));
            } else {
                candidates.push(anc.join("resources").join("tor").join("tor"));
                candidates.push(anc.join("resources").join("tor").join("Tor").join("tor"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cfg!(windows) {
            candidates.push(cwd.join("resources").join("tor").join("Tor").join("tor.exe"));
            candidates.push(cwd.join("resources").join("tor").join("tor.exe"));
        } else {
            candidates.push(cwd.join("resources").join("tor").join("tor"));
            candidates.push(cwd.join("resources").join("tor").join("Tor").join("tor"));
        }
    }
    let base = tor_dir(state_dir);
    if cfg!(windows) {
        candidates.push(base.join("Tor").join("tor.exe"));
        candidates.push(base.join("tor").join("tor.exe"));
        candidates.push(base.join("tor.exe"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            candidates.push(
                local
                    .join("Programs")
                    .join("OpenCode Rune")
                    .join("resources")
                    .join("tor")
                    .join("Tor")
                    .join("tor.exe"),
            );
            candidates.push(local.join("Tor Browser").join("Browser").join("TorBrowser").join("Tor").join("tor.exe"));
        }
        if let Some(pf) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            candidates.push(pf.join("Desktop").join("Tor Browser").join("Browser").join("TorBrowser").join("Tor").join("tor.exe"));
        }
    } else {
        candidates.push(base.join("tor"));
        candidates.push(base.join("tor").join("tor"));
        candidates.push(base.join("Tor").join("tor"));
        for p in [
            "/usr/bin/tor",
            "/usr/local/bin/tor",
            "/opt/homebrew/bin/tor",
            "/usr/local/opt/tor/bin/tor",
            "/Applications/Tor Browser.app/Contents/MacOS/Tor/tor",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }
    for cand in candidates {
        if cand.is_file() {
            return Some(cand);
        }
    }
    find_on_path(if cfg!(windows) { "tor.exe" } else { "tor" })
}

pub fn build_torrc(
    dir: &Path,
    socks_port: u16,
    control_port: u16,
    exe: &Path,
    country: &str,
) -> String {
    let data = dir.join("data").to_string_lossy().replace('\\', "/");
    let log = dir.join("tor.log").to_string_lossy().replace('\\', "/");
    let cookie = dir
        .join("control_auth_cookie")
        .to_string_lossy()
        .replace('\\', "/");
    let mut lines = vec![
        format!("Log notice file {log}"),
        format!("SocksPort 127.0.0.1:{socks_port}"),
        format!("ControlPort 127.0.0.1:{control_port}"),
        "CookieAuthentication 1".to_owned(),
        format!("CookieAuthFile {cookie}"),
        format!("DataDirectory {data}"),
    ];
    if let Some(gdir) = geo_dir(exe) {
        let g = gdir.to_string_lossy().replace('\\', "/");
        lines.push(format!("GeoIPFile {g}/geoip"));
        lines.push(format!("GeoIPv6File {g}/geoip6"));
        let cc = country.trim().to_ascii_lowercase();
        if cc.len() == 2 && cc.bytes().all(|b| b.is_ascii_lowercase()) {
            lines.push(format!("ExitNodes {{{cc}}}"));
            lines.push("StrictNodes 1".to_owned());
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn format_excluded_nodes(burned: &VecDeque<String>) -> String {
    burned
        .iter()
        .filter(|ip| !ip.trim().is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

fn push_burned(burned: &mut VecDeque<String>, ip: &str) {
    let ip = ip.trim();
    if ip.is_empty() || burned.iter().any(|x| x == ip) {
        return;
    }
    if burned.len() >= MAX_BURNED {
        burned.pop_front();
    }
    burned.push_back(ip.to_owned());
}

#[cfg(test)]
pub fn set_test_url(url: Option<String>) {
    if let Ok(mut g) = state_lock().lock() {
        g.test_url = url;
    }
}

pub fn live_proxy_url() -> Option<String> {
    let Ok(mut g) = state_lock().lock() else {
        return None;
    };
    #[cfg(test)]
    if let Some(u) = &g.test_url {
        return Some(u.clone());
    }
    refresh_child_liveness(&mut g);
    if g.state == "connected" && g.child.is_some() {
        Some(build_socks_url(g.socks_port, g.circuit))
    } else {
        None
    }
}

pub fn is_running() -> bool {
    live_proxy_url().is_some()
}

fn configured_u16(settings: &Value, key: &str, def: u16) -> u16 {
    settings
        .pointer(&format!("/tor/{key}"))
        .and_then(Value::as_u64)
        .filter(|&p| (1024..=65535).contains(&p))
        .map_or(def, |p| p as u16)
}

fn configured_str(settings: &Value, key: &str) -> String {
    settings
        .pointer(&format!("/tor/{key}"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned()
}

pub fn status(state_dir: &Path, settings: &Value) -> Value {
    let cfg_path = configured_str(settings, "helperPath");
    let exe = find_tor(Some(&cfg_path), state_dir);
    let has_geoip = exe.as_deref().and_then(geo_dir).is_some();
    let cfg_socks = configured_u16(settings, "socksPort", DEFAULT_SOCKS_PORT);
    let cfg_ctrl = configured_u16(settings, "controlPort", DEFAULT_CONTROL_PORT);
    let country = configured_str(settings, "country").to_ascii_uppercase();
    let auto_start = settings
        .pointer("/tor/autoStart")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (state, busy, egress, socks_port, control_port, burned_count, last_error) = state_lock()
        .lock()
        .ok()
        .map(|mut g| {
            refresh_child_liveness(&mut g);
            (
                g.state.clone(),
                g.busy,
                g.egress.clone(),
                if g.state == "connected" {
                    g.socks_port
                } else {
                    cfg_socks
                },
                if g.state == "connected" {
                    g.control_port
                } else {
                    cfg_ctrl
                },
                g.burned.len(),
                g.last_error.clone(),
            )
        })
        .unwrap_or_else(|| {
            (
                "disconnected".into(),
                false,
                None,
                cfg_socks,
                cfg_ctrl,
                0,
                String::new(),
            )
        });
    let effective_state = if exe.is_none() && state == "disconnected" {
        "not_installed".to_owned()
    } else {
        state
    };
    json!({
        "state": effective_state,
        "running": effective_state == "connected",
        "busy": busy,
        "installed": exe.is_some(),
        "helperPath": exe.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "geoip": has_geoip,
        "socksPort": socks_port,
        "controlPort": control_port,
        "country": country,
        "burnedCount": burned_count,
        "autoStart": auto_start,
        "egress": egress.map(|e| json!({ "ip": e.ip, "colo": e.colo, "loc": e.loc })),
        "lastError": last_error,
        "config": {
            "country": country,
            "socksPort": cfg_socks,
            "controlPort": cfg_ctrl,
            "helperPath": cfg_path,
            "autoStart": auto_start,
        }
    })
}

pub fn parse_port_pair_valid(socks_port: u64, control_port: u64) -> bool {
    (1024..=65535).contains(&socks_port)
        && (1024..=65535).contains(&control_port)
        && socks_port != control_port
}

pub fn apply_settings(state: &StandaloneState, val: Value) -> (u16, Value) {
    let dir = &state.backend.state_dir;
    let res = crate::storage::update_settings(dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let slot = root.entry("tor").or_insert_with(|| json!({}));
        let Some(dst) = slot.as_object_mut() else {
            return Err("corrupt_settings");
        };
        if let Some(obj) = val.as_object() {
            if let Some(c) = obj.get("country").and_then(Value::as_str) {
                let cc = c.trim().to_ascii_uppercase();
                if !cc.is_empty() && (cc.len() != 2 || !cc.bytes().all(|b| b.is_ascii_uppercase()))
                {
                    return Err("Country must be a 2-letter ISO code (e.g. DE, US) or empty");
                }
                dst.insert("country".into(), json!(cc));
            }
            for (key, min, max) in [("socksPort", 1024u64, 65535), ("controlPort", 1024, 65535)] {
                if let Some(n) = obj.get(key).and_then(Value::as_u64) {
                    if !(min..=max).contains(&n) {
                        return Err("Port must be between 1024 and 65535");
                    }
                    dst.insert(key.into(), json!(n));
                }
            }
            if let Some(hp) = obj.get("helperPath").and_then(Value::as_str) {
                dst.insert("helperPath".into(), json!(hp.trim()));
            }
            if let Some(a) = obj.get("autoStart").and_then(Value::as_bool) {
                dst.insert("autoStart".into(), json!(a));
            }
            let sp = dst
                .get("socksPort")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SOCKS_PORT as u64);
            let cp = dst
                .get("controlPort")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_CONTROL_PORT as u64);
            if !parse_port_pair_valid(sp, cp) {
                return Err("SOCKS port and Control port must be different");
            }
        }
        Ok(())
    });
    match res {
        Ok(Ok(())) => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            (200, status(dir, &s))
        }
        Ok(Err(msg)) => (400, json!({ "error": msg })),
        Err(_) => (500, json!({ "error": "save_failed" })),
    }
}

pub fn stop_all_sync() {
    if let Ok(mut g) = state_lock().lock() {
        if let Some(mut c) = g.child.take() {
            let _ = c.start_kill();
        }
        g.state = "disconnected".to_owned();
        g.busy = false;
        g.egress = None;
    }
}

pub fn disconnect(state: &StandaloneState) -> Value {
    stop_all_sync();
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Tor",
        "tor://local",
        false,
        true,
    );
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    status(&state.backend.state_dir, &s)
}

pub async fn connect(state: &StandaloneState) -> (u16, Value) {
    let _op = op_lock().lock().await;
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    let cfg_path = configured_str(&settings, "helperPath");
    let Some(exe) = find_tor(Some(&cfg_path), &dir) else {
        let msg = if cfg!(windows) {
            "Tor is not installed (tor.exe). Click Download Tor Expert Bundle or set helper path."
        } else {
            "Tor is not installed. Install the 'tor' package or click Download Tor Expert Bundle."
        };
        if let Ok(mut g) = state_lock().lock() {
            g.state = "not_installed".to_owned();
            g.last_error = msg.to_owned();
        }
        return (503, json!({ "ok": false, "error": msg }));
    };

    let (warm_url, was_connected) = state_lock()
        .lock()
        .ok()
        .map(|mut g| {
            let alive = g
                .child
                .as_mut()
                .is_some_and(|c| c.try_wait().ok().flatten().is_none());
            if alive && g.state == "connected" {
                (Some(build_socks_url(g.socks_port, g.circuit)), true)
            } else {
                (None, false)
            }
        })
        .unwrap_or((None, false));
    if was_connected
        && let Some(u) = warm_url
        && let Some(info) = trace_via_proxy_url(Some(&u), 8000).await
    {
        if let Ok(mut g) = state_lock().lock() {
            g.egress = Some(info);
            g.last_error.clear();
        }
        ensure_managed_route(&dir, ROUTE_ID, "Tor", "tor://local", true, false);
        return (200, status(&dir, &settings));
    }

    stop_all_sync();
    let mut avoid = HashSet::new();
    let req_socks = configured_u16(&settings, "socksPort", DEFAULT_SOCKS_PORT);
    let socks_port = match free_port(req_socks, &avoid) {
        Ok(p) => p,
        Err(e) => {
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = e.clone();
            }
            return (500, json!({ "ok": false, "error": e }));
        }
    };
    avoid.insert(socks_port);
    let req_ctrl = configured_u16(&settings, "controlPort", DEFAULT_CONTROL_PORT);
    let control_port = match free_port(req_ctrl, &avoid) {
        Ok(p) => p,
        Err(e) => {
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = e.clone();
            }
            return (500, json!({ "ok": false, "error": e }));
        }
    };
    let country = configured_str(&settings, "country");
    let tdir = tor_dir(&dir);
    let _ = std::fs::create_dir_all(tdir.join("data"));
    let _ = std::fs::remove_file(tdir.join("tor.log"));
    let _ = std::fs::remove_file(cookie_path(&dir));
    let rc_path = tdir.join("torrc");
    let torrc = build_torrc(&tdir, socks_port, control_port, &exe, &country);
    if let Err(e) = std::fs::write(&rc_path, torrc) {
        let msg = format!("Could not write torrc: {e}");
        if let Ok(mut g) = state_lock().lock() {
            g.state = "error".to_owned();
            g.last_error = msg.clone();
        }
        return (500, json!({ "ok": false, "error": msg }));
    }

    let mut cmd = Command::new(&exe);
    cmd.arg("-f")
        .arg(&rc_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut cmd);
    let child = match cmd.spawn() {
        Ok(c) => {
            bind_child_to_job(&c);
            c
        }
        Err(e) => {
            let msg = format!("Tor could not start ({e}).");
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = msg.clone();
            }
            return (502, json!({ "ok": false, "error": msg }));
        }
    };
    let circuit = if let Ok(mut g) = state_lock().lock() {
        g.child = Some(child);
        g.socks_port = socks_port;
        g.control_port = control_port;
        g.busy = true;
        g.state = "connecting".to_owned();
        g.last_error.clear();
        g.circuit
    } else {
        1
    };

    let socks_url = build_socks_url(socks_port, circuit);
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        if let Some(info) = trace_via_proxy_url(Some(&socks_url), 8000).await {
            if let Ok(mut g) = state_lock().lock() {
                g.busy = false;
                g.state = "connected".to_owned();
                g.egress = Some(info);
                g.last_error.clear();
            }
            ensure_managed_route(&dir, ROUTE_ID, "Tor", "tor://local", true, false);
            clear_route_limits(&dir, ROUTE_ID);
            return (200, status(&dir, &settings));
        }
        let exited = state_lock()
            .lock()
            .ok()
            .and_then(|mut g| g.child.as_mut().map(|c| c.try_wait().ok().flatten().is_some()))
            .unwrap_or(true);
        if exited {
            let msg = "Tor stopped while starting. Another program may be using its port; try again or pick another mode.";
            stop_all_sync();
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = msg.to_owned();
            }
            return (502, json!({ "ok": false, "error": msg }));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    stop_all_sync();
    let msg = "Tor did not finish connecting in 90 s.";
    if let Ok(mut g) = state_lock().lock() {
        g.state = "error".to_owned();
        g.last_error = msg.to_owned();
    }
    (504, json!({ "ok": false, "error": msg }))
}

pub async fn rotate(state: &StandaloneState) -> (u16, Value) {
    let _op = op_lock().lock().await;
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    if !is_running() {
        drop(_op);
        return connect(state).await;
    }
    let cfg_path = configured_str(&settings, "helperPath");
    let exe = find_tor(Some(&cfg_path), &dir);
    let has_geoip = exe.as_deref().and_then(geo_dir).is_some();
    let country = configured_str(&settings, "country");
    let exits = if country.is_empty() || !has_geoip {
        "SETCONF ExitNodes StrictNodes".to_owned()
    } else {
        format!(
            "SETCONF ExitNodes={{{}}} StrictNodes=1",
            country.to_ascii_lowercase()
        )
    };
    let (prev_ip, control_port, socks_port, excluded) = {
        let Ok(mut g) = state_lock().lock() else {
            return (500, json!({ "ok": false, "error": "tor_lock_failed" }));
        };
        let prev = g.egress.as_ref().map(|e| e.ip.clone()).unwrap_or_default();
        push_burned(&mut g.burned, &prev);
        g.busy = true;
        (prev, g.control_port, g.socks_port, format_excluded_nodes(&g.burned))
    };
    let exclude = if excluded.is_empty() {
        "SETCONF ExcludeExitNodes".to_owned()
    } else {
        format!("SETCONF ExcludeExitNodes={excluded}")
    };
    let cookie = cookie_path(&dir);
    let reply = tokio::task::spawn_blocking(move || {
        let mut out = String::new();
        let auth = std::fs::read(&cookie)
            .map(|b| format!("AUTHENTICATE {}", hex_lower(&b)))
            .unwrap_or_else(|_| "AUTHENTICATE".to_owned());
        if let Ok(mut sock) = TcpStream::connect(("127.0.0.1", control_port)) {
            let _ = sock.set_read_timeout(Some(Duration::from_secs(8)));
            let _ = sock.write_all(format!("{auth}\r\n{exits}\r\n{exclude}\r\nQUIT\r\n").as_bytes());
            let _ = sock.read_to_string(&mut out);
        }
        out
    })
    .await
    .unwrap_or_default();

    if reply.lines().filter(|l| l.starts_with("250 OK")).count() < 3 {
        if let Ok(mut g) = state_lock().lock() {
            g.busy = false;
            g.last_error = "Tor refused the new circuit request.".to_owned();
        }
        return (
            502,
            json!({ "ok": false, "error": "Tor refused the new circuit request." }),
        );
    }

    let next_circuit = if let Ok(mut g) = state_lock().lock() {
        g.circuit = g.circuit.wrapping_add(1);
        g.circuit
    } else {
        2
    };
    let socks_url = build_socks_url(socks_port, next_circuit);
    let mut latest = None;
    for _ in 0..20 {
        if let Some(info) = trace_via_proxy_url(Some(&socks_url), 8000).await {
            let changed = prev_ip.is_empty() || info.ip != prev_ip;
            latest = Some(info);
            if changed {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    if let Ok(mut g) = state_lock().lock() {
        g.busy = false;
        if let Some(info) = latest {
            g.egress = Some(info);
            g.last_error.clear();
            drop(g);
            clear_route_limits(&dir, ROUTE_ID);
            return (200, status(&dir, &settings));
        }
        g.last_error = "Tor did not answer after the new circuit.".to_owned();
    }
    (
        502,
        json!({ "ok": false, "error": "Tor did not answer after the new circuit." }),
    )
}

fn parse_latest_tor_version(html: &str) -> Option<String> {
    let mut best: Option<(Vec<u32>, String)> = None;
    for part in html.split("href=\"").skip(1) {
        let Some(end) = part.find("/\"") else {
            continue;
        };
        let ver = &part[..end];
        let segs: Option<Vec<u32>> = ver
            .split('.')
            .map(|s| {
                (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| s.parse().ok())
                    .flatten()
            })
            .collect();
        let Some(nums) = segs else {
            continue;
        };
        if nums.len() >= 2 && best.as_ref().is_none_or(|(b, _)| nums > *b) {
            best = Some((nums, ver.to_owned()));
        }
    }
    best.map(|(_, v)| v)
}

pub async fn install(state: &StandaloneState) -> (u16, Value) {
    let _op = op_lock().lock().await;
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    let cfg_path = configured_str(&settings, "helperPath");
    if find_tor(Some(&cfg_path), &dir).is_some() {
        return (200, status(&dir, &settings));
    }
    if let Ok(mut g) = state_lock().lock() {
        g.busy = true;
        g.last_error.clear();
    }
    let result = download_tor_bundle(&dir).await;
    if let Ok(mut g) = state_lock().lock() {
        g.busy = false;
        match &result {
            Ok(()) => {
                g.state = "disconnected".to_owned();
                g.last_error.clear();
            }
            Err(e) => g.last_error = e.clone(),
        }
    }
    match result {
        Ok(()) => (200, status(&dir, &settings)),
        Err(msg) => (502, json!({ "ok": false, "error": msg })),
    }
}

async fn download_tor_bundle(state_dir: &Path) -> Result<(), String> {
    let archive_prefix = if cfg!(windows) {
        "tor-expert-bundle-windows-x86_64-"
    } else if cfg!(target_os = "macos") {
        "tor-expert-bundle-macos-x86_64-"
    } else {
        "tor-expert-bundle-linux-x86_64-"
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let index = client
        .get("https://dist.torproject.org/torbrowser/")
        .send()
        .await
        .map_err(|e| format!("Could not reach dist.torproject.org: {e}"))?
        .text()
        .await
        .map_err(|e| format!("Could not read Tor version index: {e}"))?;
    let version = parse_latest_tor_version(&index)
        .ok_or_else(|| "Could not determine latest Tor Expert Bundle version".to_owned())?;
    let name = format!("{archive_prefix}{version}.tar.gz");
    let base = format!("https://dist.torproject.org/torbrowser/{version}");
    let sums = client
        .get(format!("{base}/sha256sums-signed-build.txt"))
        .send()
        .await
        .map_err(|e| format!("Could not fetch Tor checksums: {e}"))?
        .text()
        .await
        .map_err(|e| format!("Could not read Tor checksums: {e}"))?;
    let expected = sums
        .lines()
        .find_map(|line| {
            let mut it = line.split_whitespace();
            let hash = it.next()?;
            let file = it.next()?.trim_start_matches('*').trim_start_matches("./");
            (file == name).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("Checksum entry for {name} not found"))?;
    let bytes = client
        .get(format!("{base}/{name}"))
        .send()
        .await
        .map_err(|e| format!("Tor download failed: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("Tor download body failed: {e}"))?;
    let actual = hex_lower(digest(&SHA256, &bytes).as_ref());
    if actual != expected {
        return Err(format!("Tor Expert Bundle SHA-256 mismatch ({actual})"));
    }
    let out_dir = tor_dir(state_dir);
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("Could not create Tor dir: {e}"))?;
    let archive_path = out_dir.join(format!("tor-bundle-{}.tar.gz", uuid::Uuid::new_v4().simple()));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    std::fs::write(&archive_path, &bytes).map_err(|e| format!("Could not write archive: {e}"))?;
    let _cleanup = Cleanup(archive_path.clone());
    let mut tar = Command::new("tar");
    tar.arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&out_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_window(&mut tar);
    let out = tar
        .output()
        .await
        .map_err(|e| format!("Could not run tar to unpack Tor: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Tor Expert Bundle unpack failed: {}", err.trim()));
    }
    Ok(())
}
