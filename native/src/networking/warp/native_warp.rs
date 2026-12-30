//! Native Rust Cloudflare WARP manager (`usque` MASQUE over HTTP/2).
//! Ports `backend/warp.ts`: identity auto-registration (`register --accept-tos`),
//! pooled local SOCKS5 tunnels (1..=4), plain/split handshake (`USQUE_FRAGMENT`) fallback
//! across H2 endpoints, SOCKS5 + trace verification, managed route sync, and round-robin exit selection.
#![allow(dead_code)]
#[path = "helper_diagnostics.rs"]
mod diagnostics;
pub(super) use diagnostics::resolve_usque;
use super::native_server::StandaloneState;
use super::native_vpn_common::{
    EgressInfo, ensure_managed_route, free_port, hide_window, now_ms, socks5_alive,
    trace_via_socks,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};

const H2_ENDPOINTS: &[&str] = &["162.159.198.183", "162.159.198.2"];
const DEFAULT_SPLIT: &str = "64:2:2048";
const ROUTE_ID: &str = "warp";

#[path="lifecycle.rs"]
mod lifecycle;

struct WarpTunnel {
    port: u16,
    index: usize,
    endpoint: String,
    split: bool,
    egress: Option<EgressInfo>,
    started_at: u64,
    child: Option<Child>,
}

struct WarpState {
    tunnels: HashMap<u16, WarpTunnel>,
    egress: Option<EgressInfo>,
    busy: bool,
    state: String,
    last_error: String,
    progress_percent: u8,
    progress_stage: String,
    progress_message: String,
    rr: usize,
    working_split: Option<bool>,
    epoch: u64,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    #[cfg(test)]
    test_port: Option<u16>,
}

impl Default for WarpState {
    fn default() -> Self {
        Self {
            tunnels: HashMap::new(),
            egress: None,
            busy: false,
            state: "disconnected".to_owned(),
            last_error: String::new(),
            progress_percent: 0,
            progress_stage: "idle".to_owned(),
            progress_message: "WARP is idle".to_owned(),
            rr: 0,
            working_split: None,
            epoch: 0,
            cancel: None,
            #[cfg(test)]
            test_port: None,
        }
    }
}

fn runtime() -> &'static Mutex<WarpState> {
    static RT: OnceLock<Mutex<WarpState>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(WarpState::default()))
}

#[cfg(test)]
pub fn set_test_port(port: Option<u16>) {
    if let Ok(mut rt) = runtime().lock() {
        rt.test_port = port;
    }
}

fn set_progress(percent: u8, stage: &str, message: &str) {
    if let Ok(mut rt) = runtime().lock() {
        rt.progress_percent = percent;
        rt.progress_stage = stage.to_owned();
        rt.progress_message = message.to_owned();
    }
}

fn base_port(settings: &Value) -> u16 {
    settings
        .get("warpProxyPort")
        .or_else(|| settings.pointer("/warp/port"))
        .and_then(Value::as_u64)
        .filter(|&p| (1024..=65535).contains(&p))
        .unwrap_or(40000) as u16
}

fn helper_path_cfg(settings: &Value) -> Option<&str> {
    settings
        .pointer("/warp/helperPath")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn identity_file(state_dir: &Path, index: usize) -> PathBuf {
    state_dir
        .join("warp")
        .join(format!("identity-{}.json", index + 1))
}

fn valid_identity(file: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(file) else {
        return false;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    doc.get("private_key")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
        && doc
            .get("access_token")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        && doc
            .get("endpoint_pub_key")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

fn write_identity_endpoint(file: &Path, endpoint: &str) -> Result<(), String> {
    let raw = std::fs::read_to_string(file)
        .map_err(|_| "WARP identity is missing or unreadable".to_owned())?;
    let mut doc: Value = serde_json::from_str(&raw)
        .map_err(|_| "WARP identity is missing or unreadable".to_owned())?;
    if doc.get("endpoint_h2_v4").and_then(Value::as_str) != Some(endpoint) {
        doc["endpoint_h2_v4"] = json!(endpoint);
        std::fs::write(file, serde_json::to_string_pretty(&doc).unwrap_or_default())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Exact `usque` MASQUE HTTP/2 argument layout from `backend/warp.ts:202`.
pub fn build_usque_socks_args(identity_path: &str, port: u16) -> Result<Vec<String>, &'static str> {
    if port < 1024 || identity_path.is_empty() || identity_path.contains(['\r', '\n', '\0']) {
        return Err("invalid_config_field");
    }
    Ok(vec![
        "-c".to_owned(),
        identity_path.to_owned(),
        "socks".to_owned(),
        "--http2".to_owned(),
        "-b".to_owned(),
        "127.0.0.1".to_owned(),
        "-p".to_owned(),
        port.to_string(),
        "-d".to_owned(),
        "8.8.8.8".to_owned(),
        "-d".to_owned(),
        "9.9.9.9".to_owned(),
        "--keepalive-period".to_owned(),
        "10s".to_owned(),
        "--always-reconnect".to_owned(),
    ])
}

async fn register_identity(helper: &Path, file: &Path) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(file);
    let mut cmd = Command::new(helper);
    cmd.arg("-c")
        .arg(file)
        .arg("register")
        .arg("--accept-tos")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .env_remove("USQUE_FRAGMENT")
        .kill_on_drop(true);
    hide_window(&mut cmd);
    let out = tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .map_err(|_| "WARP registration timed out".to_owned())?
        .map_err(|e| format!("WARP registration could not start: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let combined = format!("{stdout}\n{stderr}");
        return Err(diagnostics::registration_error(&combined));
    }
    if !valid_identity(file) {
        return Err("WARP registration finished without a usable identity".to_owned());
    }
    Ok(())
}

fn split_order(mode: &str, working: Option<bool>) -> Vec<&'static str> {
    match mode {
        "off" => vec![""],
        "on" => vec![DEFAULT_SPLIT],
        _ if working == Some(true) => vec![DEFAULT_SPLIT, ""],
        _ => vec!["", DEFAULT_SPLIT],
    }
}

fn endpoint_candidates(preferred: &str) -> Vec<String> {
    let mut out = Vec::new();
    let p = preferred.trim();
    if !p.is_empty() {
        out.push(p.to_owned());
    }
    for ep in H2_ENDPOINTS {
        if !out.iter().any(|x| x == ep) {
            out.push((*ep).to_owned());
        }
    }
    out
}

async fn start_one_tunnel(
    helper: &Path,
    identity: &Path,
    index: usize,
    port: u16,
    preferred_endpoint: &str,
    split_mode: &str,
) -> Result<WarpTunnel, String> {
    let mut tried = Vec::new();
    let working = runtime().lock().ok().and_then(|rt| rt.working_split);
    for split in split_order(split_mode, working) {
        for ep in endpoint_candidates(preferred_endpoint) {
            write_identity_endpoint(identity, &ep)?;
            let label = format!("{ep} {}", if split.is_empty() { "plain" } else { "split" });
            set_progress(55, "starting", &format!("Trying {label}…"));
            let args = build_usque_socks_args(&identity.to_string_lossy(), port)?;
            let mut cmd = Command::new(helper);
            cmd.args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .stdin(Stdio::null())
                .kill_on_drop(true);
            if split.is_empty() {
                cmd.env_remove("USQUE_FRAGMENT");
            } else {
                cmd.env("USQUE_FRAGMENT", split);
            }
            hide_window(&mut cmd);
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("WARP helper could not be started: {e}"))?;
            super::native_vpn_common::bind_child_to_job(&child);
            let stderr_buf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            if let Some(err) = child.stderr.take() {
                let buf = std::sync::Arc::clone(&stderr_buf);
                tokio::spawn(async move {
                    use tokio::io::AsyncBufReadExt;
                    let mut lines = tokio::io::BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Ok(mut g) = buf.lock() {
                            if g.len() > 2000 {
                                g.clear();
                            }
                            g.push_str(line.trim());
                            g.push('\n');
                        }
                    }
                });
            }
            let mut alive = false;
            for _ in 0..40 {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                if socks5_alive(port, 800).await {
                    alive = true;
                    break;
                }
            }
            if alive {
                let until = tokio::time::Instant::now() + Duration::from_secs(15);
                while tokio::time::Instant::now() < until {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    if let Some(eg) = trace_via_socks(port, 4000).await {
                        if eg.warp != "off" {
                            return Ok(WarpTunnel {
                                port,
                                index,
                                endpoint: ep,
                                split: !split.is_empty(),
                                egress: Some(eg),
                                started_at: now_ms(),
                                child: Some(child),
                            });
                        }
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
            let _ = child.start_kill();
            let reason = stderr_buf.lock().ok()
                .map(|s| diagnostics::short_reason(&s, alive))
                .unwrap_or("helper stopped");
            tried.push(format!("{label}: {reason}"));
        }
    }
    Err(diagnostics::explain(&tried))
}

pub(super) fn stop_all_sync() {
    if let Ok(mut rt) = runtime().lock() {
        rt.stop();
    }
}

pub fn is_running() -> bool {
    runtime()
        .lock()
        .ok()
        .is_some_and(|rt| !rt.tunnels.is_empty())
}

impl WarpState {
    fn select_port(&mut self, settings:&Value, advance:bool)->Option<u16>{
        #[cfg(test)]
        if let Some(p) = self.test_port { return Some(p); }
        if settings.pointer("/warp/engine").and_then(Value::as_str)==Some("disabled") { return None; }
        let mut ports: Vec<u16> = self.tunnels.keys().copied().collect();
        if ports.is_empty() { return None; }
        ports.sort_unstable();
        let idx = self.rr % ports.len();
        if advance { self.rr = self.rr.wrapping_add(1); }
        Some(ports[idx])
    }
}

/// Readiness, standby and previews never consume a round-robin turn.
pub(super) fn ready(settings:&Value)->bool{
    runtime().lock().is_ok_and(|mut rt|rt.select_port(settings,false).is_some())
}

pub fn pick_live_port(settings: &Value) -> Option<u16> {
    runtime().lock().ok()?.select_port(settings,true)
}

#[cfg(test)]
#[path="port_cases.rs"]
mod port_cases;

pub async fn connect(state: &StandaloneState, fresh: bool) -> (u16, Value) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if settings.pointer("/warp/engine").and_then(Value::as_str) == Some("disabled") {
        return (
            400,
            json!({ "ok": false, "error": "WARP is turned off. Turn it on in the WARP settings first." }),
        );
    }
    let binary = super::native_vpn_live::binary_name("warp");
    let helper = match resolve_usque(helper_path_cfg(&settings)) {
        Ok(path) => path,
        Err(reason) => return (
            503,
            json!({"ok":false, "installed":false, "binary":binary, "error":reason}),
        ),
    };
    let Some((setup, mut cancelled))=lifecycle::Setup::begin(fresh) else {
        return (409,json!({"ok":false,"error":"WARP setup is already running"}));
    };
    let stopped=|| (409,json!({"ok":false,"error":"WARP setup was cancelled"}));
    let pool = settings
        .pointer("/warp/pool")
        .and_then(Value::as_u64)
        .unwrap_or(2)
        .clamp(1, 4) as usize;
    let base = base_port(&settings);
    let preferred_ep = settings
        .pointer("/warp/endpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let split_mode = settings
        .pointer("/warp/split")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_owned();

    let mut first_err: Option<String> = None;
    let mut connected_count = 0usize;
    for i in 0..pool {
        if !setup.current() {return stopped();}
        let already = runtime()
            .lock()
            .ok()
            .is_some_and(|rt| rt.tunnels.values().any(|t| t.index == i));
        if already {
            connected_count += 1;
            continue;
        }
        let avoid: HashSet<u16> = runtime()
            .lock()
            .ok()
            .map(|rt| rt.tunnels.keys().copied().collect())
            .unwrap_or_default();
        let port = match free_port(base.saturating_add(i as u16), &avoid) {
            Ok(p) => p,
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
                break;
            }
        };
        let file = identity_file(&state.backend.state_dir, i);
        if fresh {
            let _ = std::fs::remove_file(&file);
        }
        if !valid_identity(&file) {
            set_progress(
                (25 + i * 10) as u8,
                "registering",
                &format!("Registering WARP identity {}/{pool}…", i + 1),
            );
            let Some(registration) = lifecycle::stage(
                &mut cancelled, register_identity(&helper, &file),
            ).await else { return stopped() };
            if !setup.current() { return stopped(); }
            if let Err(e) = registration {
                if first_err.is_none() {
                    first_err = Some(e);
                }
                if connected_count > 0 {
                    break;
                }
                continue;
            }
        }
        set_progress(
            (50 + i * 10) as u8,
            "starting",
            &format!("Starting WARP tunnel {}/{pool} on port {port}…", i + 1),
        );
        let Some(launch) = lifecycle::stage(
            &mut cancelled, start_one_tunnel(&helper, &file, i, port, &preferred_ep, &split_mode),
        ).await else { return stopped() };
        match launch {
            Ok(tunnel) => {
                if let Ok(mut rt) = runtime().lock() {
                    if !setup.owns(&rt) {return stopped();}
                    if rt.egress.is_none() {
                        rt.egress = tunnel.egress.clone();
                    }
                    rt.working_split = Some(tunnel.split);
                    rt.tunnels.insert(port, tunnel);
                    lifecycle::monitor(state.backend.state_dir.clone(), rt.epoch, port, 0);
                    rt.state = "connected".to_owned();
                }
                connected_count += 1;
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    if let Ok(mut rt) = runtime().lock() {
        if !setup.owns(&rt) {return stopped();}
        connected_count=rt.tunnels.len();
        if connected_count == 0 {
            rt.state = "error".to_owned();
            rt.last_error = first_err
                .clone()
                .unwrap_or_else(|| "No WARP tunnel could be started.".to_owned());
        } else {
            rt.state = "connected".to_owned();
            rt.progress_percent = 100;
            rt.progress_stage = "connected".to_owned();
            rt.progress_message = "Cloudflare WARP is connected".to_owned();
        }
    }

    if connected_count == 0 {
        return (
            502,
            json!({
                "ok": false,
                "binary": binary,
                "error": first_err.unwrap_or_else(|| "No WARP tunnel could be started.".to_owned()),
            }),
        );
    }
    let _publication=lifecycle::publication();
    // The requested base port may already belong to a different process.
    let port=runtime().lock().ok().filter(|rt|setup.owns(rt))
        .and_then(|rt|rt.tunnels.keys().copied().min());
    let Some(port)=port else{return stopped()};
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Cloudflare WARP",
        &format!("socks5://127.0.0.1:{port}"),
        true,
        false,
    );
    drop(setup);
    let fresh_s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh_s);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
        o.insert("binary".into(), json!(binary));
    }
    (200, doc)
}

pub fn disconnect(state: &StandaloneState) -> Value {
    let _publication=lifecycle::publication();
    stop_all_sync();
    set_progress(0, "idle", "WARP is disconnected");
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Cloudflare WARP",
        &format!("socks5://127.0.0.1:{}", base_port(&fresh)),
        false,
        true,
    );
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    doc
}

pub fn apply_settings(state: &StandaloneState, patch: Value) -> (u16, Value) {
    let Some(obj) = patch.as_object() else {
        return (400, json!({ "error": "bad_json" }));
    };
    if let Some(value) = obj.get("endpoint")
        && !value.as_str().is_some_and(|v|v.is_empty() || v.parse::<std::net::Ipv4Addr>().is_ok()) {
        return (400, json!({"error":{"message":"Enter an IPv4 address without a port."}}));
    }
    if let Some(value) = obj.get("split")
        && !matches!(value.as_str(),Some("auto"|"off"|"on")) {
        return (400, json!({"error":{"message":"Choose auto, off or on."}}));
    }
    if obj.get("port").is_some_and(|v| v.as_u64().is_none()) {
        return (400,json!({"error":"Port must be between 1024 and 65535."}));
    }
    let running = runtime()
        .lock()
        .ok()
        .is_some_and(|rt| !rt.tunnels.is_empty());
    let mut disabled = false;
    let res = crate::storage::update_settings(&state.backend.state_dir, |s| {
        let root = s.as_object_mut().ok_or("corrupt_settings")?;
        if let Some(p) = obj.get("port").and_then(Value::as_u64) {
            let cur = root
                .get("warpProxyPort")
                .and_then(Value::as_u64)
                .or_else(|| root.get("warp").and_then(|w| w.get("port")).and_then(Value::as_u64))
                .unwrap_or(40000);
            if p != cur && running {
                return Err("Stop WARP before changing its local proxy port.");
            }
            if !(1024..=65535).contains(&p) {
                return Err("Port must be between 1024 and 65535.");
            }
            root.insert("warpProxyPort".into(), json!(p));
            if let Some(route)=root.get_mut("routes").and_then(Value::as_array_mut)
                .and_then(|routes|routes.iter_mut().find(|r|r["id"]=="warp")) {
                route["url"]=json!(format!("socks5://127.0.0.1:{p}"));
            }
        }
        let warp = root.entry("warp").or_insert_with(|| json!({}));
        let dst = warp.as_object_mut().ok_or("corrupt_settings")?;
        for (k, v) in obj {
            match k.as_str() {
                "engine" => {
                    let e = v.as_str().ok_or("Invalid WARP engine")?;
                    if !matches!(e, "embedded" | "disabled") {
                        return Err("Invalid WARP engine");
                    }
                    if e == "disabled" {
                        disabled = true;
                    }
                    dst.insert("engine".into(), json!(e));
                }
                "port" => {
                    if let Some(p) = v.as_u64() {
                        dst.insert("port".into(), json!(p));
                    }
                }
                "pool" => {
                    if let Some(n) = v.as_u64() {
                        dst.insert("pool".into(), json!(n.clamp(1, 4)));
                    }
                }
                "rotateMinutes" => {
                    if let Some(n) = v.as_u64() {
                        dst.insert("rotateMinutes".into(), json!(n.min(1440)));
                    }
                }
                "autoStart" => {
                    dst.insert("autoStart".into(), json!(v.as_bool().unwrap_or(false)));
                }
                "endpoint" | "split" => {
                    dst.insert(k.clone(), v.clone());
                }
                "helperPath" => {
                    let p = v.as_str().ok_or("Invalid helper path")?.trim();
                    let previous=dst.get("helperPath").and_then(Value::as_str).unwrap_or("");
                    if previous==p {continue;}
                    if !super::client_address::may_edit_programs(){
                        return Err("Only the desktop app or an admin token may change the WARP helper.");
                    }
                    if !p.is_empty() && !Path::new(p).is_file() {
                        return Err("WARP helper path does not exist.");
                    }
                    dst.insert(k.clone(), json!(p));
                }
                _ => {}
            }
        }
        Ok::<_, &'static str>(())
    });
    match res {
        Ok(Ok(())) => {
            if disabled {
                let mut doc = disconnect(state);
                if let Some(o) = doc.as_object_mut() {
                    o.insert("ok".into(), json!(true));
                }
                return (200, doc);
            }
            let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mut doc = status(&fresh);
            if let Some(o) = doc.as_object_mut() {
                o.insert("ok".into(), json!(true));
            }
            (200, doc)
        }
        Ok(Err(msg)) => {
            let code = if msg.contains("Stop WARP") { 409 } else { 400 };
            (code, json!({ "error": msg }))
        }
        Err(_) => (500, json!({ "error": "save_failed" })),
    }
}

pub async fn rotate(state: &StandaloneState) -> (u16, Value) {
    connect(state, true).await
}

pub fn status(settings: &Value) -> Value {
    let cfg = settings.get("warp");
    let helper = resolve_usque(helper_path_cfg(settings));
    let found = helper.as_ref().ok();
    let installed = found.is_some();
    let engine = cfg
        .and_then(|c| c.get("engine"))
        .and_then(Value::as_str)
        .unwrap_or("embedded");
    let engine = if engine == "disabled" { "disabled" } else { "embedded" };
    let helper_path = cfg
        .and_then(|c| c.get("helperPath"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            found
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    let (connected, busy, st, egress, tunnels, last_err, pct, stage, msg) = runtime()
        .lock()
        .map(|rt| {
            let conn = !rt.tunnels.is_empty();
            let eg = rt.egress.as_ref().map(|e| {
                json!({
                    "ip": e.ip,
                    "colo": e.colo,
                    "warp": e.warp,
                    "loc": e.loc,
                })
            });
            let trows: Vec<Value> = rt
                .tunnels
                .values()
                .map(|t| {
                    json!({
                        "port": t.port,
                        "egressIp": t.egress.as_ref().map_or("", |e| e.ip.as_str()),
                        "endpoint": t.endpoint,
                        "split": t.split,
                        "since": t.started_at,
                        "cooling": false,
                    })
                })
                .collect();
            let state_label = if engine == "disabled" {
                "disabled".to_owned()
            } else if conn {
                "connected".to_owned()
            } else if !installed {
                "not_installed".to_owned()
            } else {
                rt.state.clone()
            };
            (
                conn,
                rt.busy,
                state_label,
                eg.unwrap_or(Value::Null),
                trows,
                rt.last_error.clone(),
                rt.progress_percent,
                rt.progress_stage.clone(),
                rt.progress_message.clone(),
            )
        })
        .unwrap_or_default();

    json!({
        "engine": engine,
        "connected": connected,
        "host": "127.0.0.1",
        "state": st,
        "busy": busy,
        "port": base_port(settings),
        "helper": { "path": helper_path, "installed": installed, "kind": "usque" },
        "egress": egress,
        "tunnels": tunnels,
        "progress": { "percent": pct, "stage": stage, "message": msg },
        "lastError": last_err,
        "autoStart": cfg.and_then(|c| c.get("autoStart")).and_then(Value::as_bool).unwrap_or(false),
        "pool": cfg.and_then(|c| c.get("pool")).and_then(Value::as_u64).unwrap_or(2),
        "rotateMinutes": cfg.and_then(|c| c.get("rotateMinutes")).and_then(Value::as_u64).unwrap_or(0),
        "platform": std::env::consts::OS,
        "canRotate": engine == "embedded" && installed,
        "canSetHelper": super::client_address::may_edit_programs(),
        "config": {
            "helperPath": helper_path_cfg(settings).unwrap_or(""),
            "endpoint": cfg.and_then(|c| c.get("endpoint")).and_then(Value::as_str).unwrap_or(""),
            "split": cfg.and_then(|c| c.get("split")).and_then(Value::as_str).unwrap_or("auto"),
        },
        "install": {
            "kind": "usque",
            "automatic": false,
            "note": if installed {
                "usque helper detected."
            } else {
                helper.as_ref().err().map(String::as_str).unwrap_or_default()
            },
        },
    })
}
