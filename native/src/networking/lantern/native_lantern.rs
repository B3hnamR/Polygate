//! Native Rust Lantern exit manager ported from `opencode-infinite` (`infinite-core/src/engine/lantern.rs`).
//! Supports the official Lantern desktop app service (`127.0.0.1:14986`) and headless `lantern-radiance`
//! with `-list-servers` / `-server <tag>` country-filtered rotation and strict managed route sync.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use super::native_vpn_common::{
    EgressInfo, bind_child_to_job, clear_route_limits, ensure_managed_route, find_on_path,
    free_port, hide_window, trace_via_proxy_url,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};

const APP_HTTP: u16 = 14986;
const APP_SERVICE: &str = r"C:\Program Files\Lantern\LanternSvc.exe";
pub const DEFAULT_HTTP_PORT: u16 = 18127;
pub const DEFAULT_SOCKS_PORT: u16 = 18128;
const SERVERS_MARKER: &str = "RADIANCE_SERVERS_JSON ";
const ROUTE_ID: &str = "lantern";

struct LanternState {
    child: Option<Child>,
    using_app: bool,
    http_port: u16,
    socks_port: u16,
    last_server: String,
    servers: Vec<(String, String)>,
    egress: Option<EgressInfo>,
    busy: bool,
    state: String,
    last_error: String,
    #[cfg(test)]
    test_url: Option<String>,
}

impl Default for LanternState {
    fn default() -> Self {
        Self {
            child: None,
            using_app: false,
            http_port: DEFAULT_HTTP_PORT,
            socks_port: DEFAULT_SOCKS_PORT,
            last_server: String::new(),
            servers: Vec::new(),
            egress: None,
            busy: false,
            state: "disconnected".to_owned(),
            last_error: String::new(),
            #[cfg(test)]
            test_url: None,
        }
    }
}

fn state_lock() -> &'static Mutex<LanternState> {
    static STATE: OnceLock<Mutex<LanternState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LanternState::default()))
}

fn op_lock() -> &'static tokio::sync::Mutex<()> {
    static OP: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    OP.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn refresh_liveness(g: &mut LanternState) {
    if g.state == "connected" {
        let alive = if g.using_app {
            app_connected()
        } else {
            g.child
                .as_mut()
                .is_some_and(|c| c.try_wait().ok().flatten().is_none())
        };
        if !alive {
            g.child = None;
            g.using_app = false;
            g.state = "disconnected".to_owned();
            g.egress = None;
        }
    }
}

pub fn current_ip() -> Option<String> {
    let mut g = state_lock().lock().ok()?;
    refresh_liveness(&mut g);
    g.egress.as_ref().map(|e| e.ip.clone()).filter(|s| !s.is_empty())
}

fn lantern_data_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("lantern")
}

pub fn app_installed() -> bool {
    cfg!(windows) && Path::new(APP_SERVICE).exists()
}

pub fn app_connected() -> bool {
    app_installed()
        && TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], APP_HTTP)),
            Duration::from_millis(150),
        )
        .is_ok()
}

pub fn find_core(configured: Option<&str>, state_dir: &Path) -> Option<PathBuf> {
    if let Some(p) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    for var in ["POLYGATE_LANTERN_CORE", "OPENCODE_LANTERN_CORE"] {
        if let Some(p) = std::env::var_os(var) {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
    }
    let name = if cfg!(windows) {
        "lantern-radiance.exe"
    } else {
        "lantern-radiance"
    };
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for anc in dir.ancestors().take(6) {
            cands.push(anc.join("resources").join("lantern").join(name));
            cands.push(anc.join("resources").join("bin").join(name));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("resources").join("lantern").join(name));
        cands.push(cwd.join("resources").join("bin").join(name));
    }
    cands.push(lantern_data_dir(state_dir).join(name));
    if cfg!(windows) {
        cands.push(PathBuf::from(r"C:\Program Files\Lantern\lantern-radiance.exe"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            cands.push(local.join("Programs").join("Lantern").join(name));
        }
    }
    for c in cands {
        if c.is_file() {
            return Some(c);
        }
    }
    find_on_path(name)
}

pub fn parse_servers_output(stdout: &str) -> Vec<(String, String)> {
    let Some(line) = stdout.lines().find(|l| l.starts_with(SERVERS_MARKER)) else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&line[SERVERS_MARKER.len()..])
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let tag = item["name"].as_str()?.trim();
            if tag.is_empty() {
                return None;
            }
            let country = item["country_code"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            Some((tag.to_owned(), country))
        })
        .collect()
}

pub fn pick_server_tag(servers: &[(String, String)], filter: &str, previous: &str) -> String {
    let want = filter.trim().to_ascii_uppercase();
    let pool: Vec<&(String, String)> = servers
        .iter()
        .filter(|(tag, cc)| {
            tag != previous && (want.is_empty() || cc.eq_ignore_ascii_case(&want))
        })
        .collect();
    if pool.is_empty() {
        return String::new();
    }
    let mut raw = [0u8; 4];
    let _ = SystemRandom::new().fill(&mut raw);
    let idx = (u32::from_le_bytes(raw) as usize) % pool.len();
    pool[idx].0.clone()
}

fn list_servers_blocking(exe: &Path, data_dir: &Path, refresh: bool) -> Vec<(String, String)> {
    use std::io::{Read, Seek, SeekFrom};
    let _ = std::fs::create_dir_all(data_dir);
    let Ok(mut out_file) = tempfile::tempfile() else {
        return Vec::new();
    };
    let Ok(stdout_handle) = out_file.try_clone() else {
        return Vec::new();
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("-data-path").arg(data_dir).arg("-list-servers");
    if refresh {
        cmd.arg("-refresh");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(stdout_handle))
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return Vec::new();
    }
    let _ = out_file.seek(SeekFrom::Start(0));
    let mut text = String::new();
    let _ = out_file.read_to_string(&mut text);
    parse_servers_output(&text)
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(150),
    )
    .is_ok()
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
    refresh_liveness(&mut g);
    if g.state == "connected" {
        let port = if g.using_app { APP_HTTP } else { g.http_port };
        Some(format!("http://127.0.0.1:{port}"))
    } else {
        None
    }
}

pub fn is_running() -> bool {
    live_proxy_url().is_some()
}

fn configured_u16(settings: &Value, key: &str, def: u16) -> u16 {
    settings
        .pointer(&format!("/lantern/{key}"))
        .and_then(Value::as_u64)
        .filter(|&p| (1024..=65535).contains(&p))
        .map_or(def, |p| p as u16)
}

fn configured_str(settings: &Value, key: &str) -> String {
    settings
        .pointer(&format!("/lantern/{key}"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned()
}

pub fn status(state_dir: &Path, settings: &Value) -> Value {
    let cfg_path = configured_str(settings, "helperPath");
    let exe = find_core(Some(&cfg_path), state_dir);
    let app_ok = app_installed();
    let cfg_http = configured_u16(settings, "httpPort", DEFAULT_HTTP_PORT);
    let cfg_socks = configured_u16(settings, "socksPort", DEFAULT_SOCKS_PORT);
    let country = configured_str(settings, "country").to_ascii_uppercase();
    let auto_start = settings
        .pointer("/lantern/autoStart")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (state, busy, using_app, http_port, socks_port, last_server, server_count, egress, last_error) =
        state_lock()
            .lock()
            .ok()
            .map(|mut g| {
                refresh_liveness(&mut g);
                (
                    g.state.clone(),
                    g.busy,
                    g.using_app,
                    if g.state == "connected" {
                        if g.using_app { APP_HTTP } else { g.http_port }
                    } else {
                        cfg_http
                    },
                    if g.state == "connected" {
                        g.socks_port
                    } else {
                        cfg_socks
                    },
                    g.last_server.clone(),
                    g.servers.len(),
                    g.egress.clone(),
                    g.last_error.clone(),
                )
            })
            .unwrap_or_else(|| {
                (
                    "disconnected".into(),
                    false,
                    false,
                    cfg_http,
                    cfg_socks,
                    String::new(),
                    0,
                    None,
                    String::new(),
                )
            });
    let effective_state = if exe.is_none() && !app_ok && state == "disconnected" {
        "not_installed".to_owned()
    } else {
        state
    };
    json!({
        "state": effective_state,
        "running": effective_state == "connected",
        "busy": busy,
        "installed": exe.is_some() || app_ok,
        "coreInstalled": exe.is_some(),
        "appInstalled": app_ok,
        "usingApp": using_app,
        "helperPath": exe.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "httpPort": http_port,
        "socksPort": socks_port,
        "country": country,
        "activeServer": last_server,
        "serverCount": server_count,
        "autoStart": auto_start,
        "egress": egress.map(|e| json!({ "ip": e.ip, "colo": e.colo, "loc": e.loc })),
        "lastError": last_error,
        "config": {
            "country": country,
            "httpPort": cfg_http,
            "socksPort": cfg_socks,
            "helperPath": cfg_path,
            "autoStart": auto_start,
        }
    })
}

pub fn parse_port_pair_valid(http_port: u64, socks_port: u64) -> bool {
    (1024..=65535).contains(&http_port)
        && (1024..=65535).contains(&socks_port)
        && http_port != socks_port
}

pub fn apply_settings(state: &StandaloneState, val: Value) -> (u16, Value) {
    let dir = &state.backend.state_dir;
    let res = crate::storage::update_settings(dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let slot = root.entry("lantern").or_insert_with(|| json!({}));
        let Some(dst) = slot.as_object_mut() else {
            return Err("corrupt_settings");
        };
        if let Some(obj) = val.as_object() {
            if let Some(c) = obj.get("country").and_then(Value::as_str) {
                let cc = c.trim().to_ascii_uppercase();
                if !cc.is_empty() && (cc.len() != 2 || !cc.bytes().all(|b| b.is_ascii_uppercase()))
                {
                    return Err("Country must be a 2-letter ISO code (e.g. US, DE) or empty");
                }
                dst.insert("country".into(), json!(cc));
            }
            for key in ["httpPort", "socksPort"] {
                if let Some(n) = obj.get(key).and_then(Value::as_u64) {
                    if !(1024..=65535).contains(&n) {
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
            let hp = dst
                .get("httpPort")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_HTTP_PORT as u64);
            let sp = dst
                .get("socksPort")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SOCKS_PORT as u64);
            if !parse_port_pair_valid(hp, sp) {
                return Err("HTTP port and SOCKS port must be different");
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
        g.using_app = false;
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
        "Lantern",
        "lantern://local",
        false,
        true,
    );
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    status(&state.backend.state_dir, &s)
}

pub async fn refresh_servers(state: &StandaloneState) -> (u16, Value) {
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    let cfg_path = configured_str(&settings, "helperPath");
    let Some(exe) = find_core(Some(&cfg_path), &dir) else {
        return (
            503,
            json!({ "ok": false, "error": "lantern-radiance is not installed on this machine." }),
        );
    };
    let ddir = lantern_data_dir(&dir);
    let list = tokio::task::spawn_blocking(move || list_servers_blocking(&exe, &ddir, true))
        .await
        .unwrap_or_default();
    if let Ok(mut g) = state_lock().lock() {
        g.servers = list.clone();
    }
    let servers_json: Vec<Value> = list
        .into_iter()
        .map(|(tag, country)| json!({ "name": tag, "country": country }))
        .collect();
    (
        200,
        json!({ "ok": true, "servers": servers_json, "count": servers_json.len() }),
    )
}

async fn connect_with_server(state: &StandaloneState, forced_server: Option<String>) -> (u16, Value) {
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    if forced_server.is_none() && app_connected() {
        let proxy = format!("http://127.0.0.1:{APP_HTTP}");
        if let Some(info) = trace_via_proxy_url(Some(&proxy), 12_000).await {
            stop_all_sync();
            if let Ok(mut g) = state_lock().lock() {
                g.using_app = true;
                g.state = "connected".to_owned();
                g.egress = Some(info);
                g.last_error.clear();
            }
            ensure_managed_route(&dir, ROUTE_ID, "Lantern", "lantern://local", true, false);
            clear_route_limits(&dir, ROUTE_ID);
            return (200, status(&dir, &settings));
        }
    }

    stop_all_sync();
    let cfg_path = configured_str(&settings, "helperPath");
    let Some(exe) = find_core(Some(&cfg_path), &dir) else {
        let msg = if app_installed() {
            "The Lantern app is not connected: turn it on in Lantern."
        } else {
            "Lantern is not installed. Put lantern-radiance(.exe) in %LOCALAPPDATA%\\Programs\\Lantern, on PATH, or set OPENCODE_LANTERN_CORE."
        };
        if let Ok(mut g) = state_lock().lock() {
            g.state = if app_installed() { "disconnected" } else { "not_installed" }.to_owned();
            g.last_error = msg.to_owned();
        }
        return (503, json!({ "ok": false, "error": msg }));
    };

    let ddir = lantern_data_dir(&dir);
    let _ = std::fs::create_dir_all(&ddir);
    let country = configured_str(&settings, "country");
    let server = match forced_server {
        Some(s) => s,
        None if !country.is_empty() => {
            let (e2, d2) = (exe.clone(), ddir.clone());
            let list = tokio::task::spawn_blocking(move || list_servers_blocking(&e2, &d2, false))
                .await
                .unwrap_or_default();
            if let Ok(mut g) = state_lock().lock() {
                g.servers = list.clone();
            }
            pick_server_tag(&list, &country, "")
        }
        None => String::new(),
    };

    let mut avoid = HashSet::new();
    let http_port = match free_port(configured_u16(&settings, "httpPort", DEFAULT_HTTP_PORT), &avoid) {
        Ok(p) => p,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };
    avoid.insert(http_port);
    let socks_port = match free_port(configured_u16(&settings, "socksPort", DEFAULT_SOCKS_PORT), &avoid) {
        Ok(p) => p,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };

    let mut cmd = Command::new(&exe);
    cmd.args([
        "-data-path",
        &ddir.to_string_lossy(),
        "-socks-addr",
        &format!("127.0.0.1:{socks_port}"),
        "-http-addr",
        &format!("127.0.0.1:{http_port}"),
        "-log-level",
        "warn",
    ]);
    if !server.is_empty() {
        cmd.args(["-server", &server]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut cmd);
    let child = match cmd.spawn() {
        Ok(c) => {
            bind_child_to_job(&c);
            c
        }
        Err(e) => {
            let msg = format!("Lantern could not start: {e}");
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = msg.clone();
            }
            return (502, json!({ "ok": false, "error": msg }));
        }
    };
    if let Ok(mut g) = state_lock().lock() {
        g.child = Some(child);
        g.using_app = false;
        g.http_port = http_port;
        g.socks_port = socks_port;
        g.busy = true;
        g.state = "connecting".to_owned();
        g.last_error.clear();
    }

    let proxy = format!("http://127.0.0.1:{http_port}");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last_probe = Instant::now() - Duration::from_secs(2);
    loop {
        if Instant::now() >= deadline {
            stop_all_sync();
            let msg = "Lantern did not connect in 60 s.";
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = msg.to_owned();
            }
            return (504, json!({ "ok": false, "error": msg }));
        }
        let exited = state_lock()
            .lock()
            .ok()
            .and_then(|mut g| g.child.as_mut().map(|c| c.try_wait().ok().flatten().is_some()))
            .unwrap_or(true);
        if exited {
            stop_all_sync();
            let msg = "Lantern exited before connecting.";
            if let Ok(mut g) = state_lock().lock() {
                g.state = "error".to_owned();
                g.last_error = msg.to_owned();
            }
            return (502, json!({ "ok": false, "error": msg }));
        }
        if listening(http_port) && last_probe.elapsed() >= Duration::from_secs(2) {
            last_probe = Instant::now();
            if let Some(info) = trace_via_proxy_url(Some(&proxy), 15_000).await {
                if let Ok(mut g) = state_lock().lock() {
                    g.busy = false;
                    g.state = "connected".to_owned();
                    g.last_server = server;
                    g.egress = Some(info);
                    g.last_error.clear();
                }
                ensure_managed_route(&dir, ROUTE_ID, "Lantern", "lantern://local", true, false);
                clear_route_limits(&dir, ROUTE_ID);
                return (200, status(&dir, &settings));
            }
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

pub async fn connect(state: &StandaloneState) -> (u16, Value) {
    let _op = op_lock().lock().await;
    connect_with_server(state, None).await
}

pub async fn rotate(state: &StandaloneState) -> (u16, Value) {
    let _op = op_lock().lock().await;
    if app_connected() {
        return (
            409,
            json!({
                "ok": false,
                "error": "The Lantern app picks its own exit: change the location in the app to get a new IP."
            }),
        );
    }
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    let previous = state_lock()
        .lock()
        .ok()
        .map(|g| g.last_server.clone())
        .unwrap_or_default();
    let country = configured_str(&settings, "country");
    let cfg_path = configured_str(&settings, "helperPath");
    let server = if let Some(exe) = find_core(Some(&cfg_path), &dir) {
        let ddir = lantern_data_dir(&dir);
        let list = tokio::task::spawn_blocking(move || list_servers_blocking(&exe, &ddir, false))
            .await
            .unwrap_or_default();
        if let Ok(mut g) = state_lock().lock() {
            g.servers = list.clone();
        }
        pick_server_tag(&list, &country, &previous)
    } else {
        String::new()
    };
    let (code, doc) = connect_with_server(state, (!server.is_empty()).then_some(server.clone())).await;
    if code < 300 {
        return (code, doc);
    }
    if !server.is_empty() {
        return connect_with_server(state, None).await;
    }
    (code, doc)
}
