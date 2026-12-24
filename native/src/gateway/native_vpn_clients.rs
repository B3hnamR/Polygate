//! Native Rust Mullvad & Windscribe CLI client controller ported from `opencode-infinite` (`vpn_clients.rs`).
//! Controls installed desktop CLIs system-wide, tracks ownership markers (`vpn-owned-{client}`) so
//! PolyGate only disconnects a VPN it started itself on shutdown, and syncs managed routes strictly.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use super::native_vpn_common::{
    EgressInfo, clear_route_limits, ensure_managed_route, find_on_path, trace_via_proxy_url,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

const MULLVAD_DEFAULT: &[&str] = &["se", "de", "nl", "ch", "no", "fi", "ro", "at"];

#[derive(Default)]
struct ClientEntry {
    connected: bool,
    busy: bool,
    location: String,
    egress: Option<EgressInfo>,
    last_error: String,
    last_probe_ms: u64,
    #[cfg(test)]
    test_connected: Option<bool>,
}

fn state_lock() -> &'static Mutex<HashMap<String, ClientEntry>> {
    static STATE: OnceLock<Mutex<HashMap<String, ClientEntry>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn op_lock(client: &str) -> &'static tokio::sync::Mutex<()> {
    static MULLVAD: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    static WINDSCRIBE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    if client == "mullvad" {
        MULLVAD.get_or_init(|| tokio::sync::Mutex::new(()))
    } else {
        WINDSCRIBE.get_or_init(|| tokio::sync::Mutex::new(()))
    }
}

pub fn current_ip(client: &str) -> Option<String> {
    state_lock()
        .lock()
        .ok()
        .and_then(|map| map.get(client).and_then(|e| e.egress.as_ref()).map(|e| e.ip.clone()))
        .filter(|s| !s.is_empty())
}

pub async fn probe_status(state_dir: &Path, settings: &Value, client: &str) -> Value {
    let now = super::native_vpn_common::now_ms();
    let should_probe = state_lock().lock().ok().is_some_and(|map| {
        let Some(e) = map.get(client) else {
            return true;
        };
        #[cfg(test)]
        if e.test_connected.is_some() {
            return false;
        }
        !e.busy && now.saturating_sub(e.last_probe_ms) >= 5_000
    });
    if should_probe && let Some(exe) = installed_exe(client) {
        if let Ok(mut map) = state_lock().lock() {
            map.entry(client.to_owned()).or_default().last_probe_ms = now;
        }
        let (ok, out) = tokio::task::spawn_blocking(move || {
            run_cli_timeout(&exe, &["status"], std::time::Duration::from_secs(4))
        })
        .await
        .unwrap_or((false, String::new()));
        let live = ok && status_says_connected(&out);
        let need_trace = if let Ok(mut map) = state_lock().lock() {
            let e = map.entry(client.to_owned()).or_default();
            if !e.busy {
                e.connected = live;
                if !live {
                    e.egress = None;
                }
                live && e.egress.is_none()
            } else {
                false
            }
        } else {
            false
        };
        if need_trace
            && let Some(info) = trace_via_proxy_url(None, 6000).await
            && let Ok(mut map) = state_lock().lock()
            && let Some(e) = map.get_mut(client)
        {
            e.egress = Some(info);
        }
    }
    status(state_dir, settings, client)
}

pub fn display_name(client: &str) -> &'static str {
    match client {
        "mullvad" => "Mullvad VPN",
        "windscribe" => "Windscribe",
        _ => "VPN",
    }
}

fn candidate_exes(client: &str) -> &'static [&'static str] {
    if cfg!(windows) {
        match client {
            "mullvad" => &[r"C:\Program Files\Mullvad VPN\resources\mullvad.exe"],
            "windscribe" => &[r"C:\Program Files\Windscribe\windscribe-cli.exe"],
            _ => &[],
        }
    } else if cfg!(target_os = "macos") {
        match client {
            "mullvad" => &[
                "/Applications/Mullvad VPN.app/Contents/Resources/mullvad",
                "/usr/local/bin/mullvad",
                "mullvad",
            ],
            "windscribe" => &[
                "/Applications/Windscribe.app/Contents/MacOS/windscribe-cli",
                "/usr/local/bin/windscribe-cli",
                "windscribe-cli",
            ],
            _ => &[],
        }
    } else {
        match client {
            "mullvad" => &["/usr/bin/mullvad", "/usr/local/bin/mullvad", "mullvad"],
            "windscribe" => &[
                "/usr/bin/windscribe-cli",
                "/usr/local/bin/windscribe-cli",
                "windscribe-cli",
            ],
            _ => &[],
        }
    }
}

pub fn installed_exe(client: &str) -> Option<PathBuf> {
    for cand in candidate_exes(client) {
        let pb = PathBuf::from(cand);
        if pb.is_file() {
            return Some(pb);
        }
        if !cand.contains('/') && !cand.contains('\\')
            && let Some(found) = find_on_path(cand)
        {
            return Some(found);
        }
    }
    None
}

fn run_cli_timeout(exe: &Path, args: &[&str], timeout: std::time::Duration) -> (bool, String) {
    use std::io::{Read, Seek, SeekFrom};
    use std::process::Stdio;
    // Use a temporary file instead of anonymous pipes: on Windows, `windscribe-cli.exe` can spawn
    // a background service helper that inherits pipe write handles and deadlocks `read_to_string`.
    let Ok(mut out_file) = tempfile::tempfile() else {
        return (false, "Could not create temp output file".to_owned());
    };
    let (Ok(stdout_file), Ok(stderr_file)) = (out_file.try_clone(), out_file.try_clone()) else {
        return (false, "Could not clone temp output file".to_owned());
    };
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, e.to_string()),
    };
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return (false, "CLI timed out".to_owned());
            }
        }
    };
    let _ = out_file.seek(SeekFrom::Start(0));
    let mut out = String::new();
    let _ = out_file.read_to_string(&mut out);
    (status.is_some_and(|s| s.success()), out)
}

fn run_cli(exe: &Path, args: &[&str]) -> (bool, String) {
    let secs = if args.first() == Some(&"disconnect") {
        15
    } else {
        60
    };
    run_cli_timeout(exe, args, std::time::Duration::from_secs(secs))
}

/// Exact parity with `infinite-core/src/vpn_clients.rs`:
/// `"disconnected"` contains `"connected"`, so strip it first.
pub fn status_says_connected(out: &str) -> bool {
    out.to_ascii_lowercase()
        .replace("disconnected", "")
        .contains("connected")
}

fn owned_marker(state_dir: &Path, client: &str) -> PathBuf {
    state_dir.join(format!("vpn-owned-{}", client.to_ascii_lowercase()))
}

pub fn mark_owned(state_dir: &Path, client: &str, owned: bool) {
    let marker = owned_marker(state_dir, client);
    if owned {
        if let Some(parent) = marker.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(marker, "");
    } else {
        let _ = std::fs::remove_file(marker);
    }
}

pub fn is_owned(state_dir: &Path, client: &str) -> bool {
    owned_marker(state_dir, client).exists()
}

pub fn pick_location(client: &str, locations: &[String], current: Option<&str>) -> Option<String> {
    let pool: Vec<String> = if !locations.is_empty() {
        locations
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    } else if client == "mullvad" {
        MULLVAD_DEFAULT.iter().map(|s| (*s).to_owned()).collect()
    } else {
        Vec::new()
    };
    let others: Vec<String> = pool
        .iter()
        .filter(|item| current != Some(item.as_str()))
        .cloned()
        .collect();
    let list = if others.is_empty() { &pool } else { &others };
    if list.is_empty() {
        return None;
    }
    let mut raw = [0u8; 4];
    let _ = SystemRandom::new().fill(&mut raw);
    let idx = (u32::from_le_bytes(raw) as usize) % list.len();
    Some(list[idx].clone())
}

#[cfg(test)]
pub fn set_test_connected(client: &str, val: Option<bool>) {
    if let Ok(mut map) = state_lock().lock() {
        map.entry(client.to_owned()).or_default().test_connected = val;
    }
}

pub fn is_connected(client: &str) -> bool {
    let Ok(map) = state_lock().lock() else {
        return false;
    };
    if let Some(entry) = map.get(client) {
        #[cfg(test)]
        if let Some(v) = entry.test_connected {
            return v;
        }
        return entry.connected;
    }
    false
}

fn configured_locations(settings: &Value, client: &str) -> Vec<String> {
    settings
        .pointer(&format!("/{client}/locations"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub fn status(state_dir: &Path, settings: &Value, client: &str) -> Value {
    let exe = installed_exe(client);
    let location_cfg = settings
        .pointer(&format!("/{client}/location"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let locations_cfg = configured_locations(settings, client);
    let auto_start = settings
        .pointer(&format!("/{client}/autoStart"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (connected, busy, active_loc, egress, last_error) = state_lock()
        .lock()
        .ok()
        .and_then(|map| {
            map.get(client).map(|e| {
                (
                    e.connected,
                    e.busy,
                    e.location.clone(),
                    e.egress.clone(),
                    e.last_error.clone(),
                )
            })
        })
        .unwrap_or((false, false, String::new(), None, String::new()));
    let state_str = if exe.is_none() && !connected {
        "not_installed"
    } else if connected {
        "connected"
    } else {
        "disconnected"
    };
    json!({
        "client": client,
        "name": display_name(client),
        "state": state_str,
        "running": connected,
        "busy": busy,
        "installed": exe.is_some(),
        "owned": is_owned(state_dir, client),
        "helperPath": exe.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        "location": active_loc,
        "autoStart": auto_start,
        "egress": egress.map(|e| json!({ "ip": e.ip, "colo": e.colo, "loc": e.loc })),
        "lastError": last_error,
        "config": {
            "location": location_cfg,
            "locations": locations_cfg,
            "autoStart": auto_start,
        }
    })
}

pub fn apply_settings(state: &StandaloneState, client: &str, val: Value) -> (u16, Value) {
    let dir = &state.backend.state_dir;
    let res = crate::storage::update_settings(dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let slot = root.entry(client).or_insert_with(|| json!({}));
        let Some(dst) = slot.as_object_mut() else {
            return Err("corrupt_settings");
        };
        if let Some(obj) = val.as_object() {
            if let Some(l) = obj.get("location").and_then(Value::as_str) {
                dst.insert("location".into(), json!(l.trim()));
            }
            if let Some(arr) = obj.get("locations").and_then(Value::as_array) {
                let list: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                dst.insert("locations".into(), json!(list));
            }
            if let Some(a) = obj.get("autoStart").and_then(Value::as_bool) {
                dst.insert("autoStart".into(), json!(a));
            }
        }
        Ok(())
    });
    match res {
        Ok(Ok(())) => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            (200, status(dir, &s, client))
        }
        Ok(Err(msg)) => (400, json!({ "error": msg })),
        Err(_) => (500, json!({ "error": "save_failed" })),
    }
}

pub async fn connect(
    state: &StandaloneState,
    client: &str,
    location_override: Option<String>,
) -> (u16, Value) {
    let _op = op_lock(client).lock().await;
    let dir = state.backend.state_dir.clone();
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    let name = display_name(client);
    let Some(exe) = installed_exe(client) else {
        let msg = format!("{name} is not installed.");
        return (503, json!({ "ok": false, "error": msg }));
    };
    let loc = location_override
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            settings
                .pointer(&format!("/{client}/location"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
    if let Ok(mut map) = state_lock().lock() {
        let e = map.entry(client.to_owned()).or_default();
        e.busy = true;
        e.last_error.clear();
    }
    let client_owned = client.to_owned();
    let loc_clone = loc.clone();
    let (ok, out) = tokio::task::spawn_blocking(move || {
        if client_owned == "mullvad" {
            if let Some(ref l) = loc_clone {
                let (set_ok, set_out) = run_cli(&exe, &["relay", "set", "location", l]);
                if !set_ok {
                    return (
                        false,
                        format!(
                            "Mullvad refused {l}: {}",
                            if set_out.trim().is_empty() {
                                "unknown error"
                            } else {
                                set_out.trim()
                            }
                        ),
                    );
                }
            }
            run_cli(&exe, &["connect", "--wait"])
        } else {
            let target = loc_clone.as_deref().unwrap_or("best");
            run_cli(&exe, &["connect", target])
        }
    })
    .await
    .unwrap_or((false, "CLI task failed".to_owned()));

    if !ok {
        let detail = out.trim();
        let msg = format!(
            "{name} did not connect: {}",
            if detail.is_empty() {
                "unknown error"
            } else {
                detail
            }
        );
        if let Ok(mut map) = state_lock().lock() {
            let e = map.entry(client.to_owned()).or_default();
            e.busy = false;
            e.last_error = msg.clone();
        }
        return (502, json!({ "ok": false, "error": msg }));
    }

    mark_owned(&dir, client, true);
    let egress = trace_via_proxy_url(None, 10_000).await;
    if let Ok(mut map) = state_lock().lock() {
        let e = map.entry(client.to_owned()).or_default();
        e.connected = true;
        e.busy = false;
        e.location = loc.unwrap_or_else(|| {
            if client == "windscribe" {
                "best".to_owned()
            } else {
                String::new()
            }
        });
        e.egress = egress;
        e.last_error.clear();
    }
    ensure_managed_route(
        &dir,
        client,
        name,
        &format!("{client}://local"),
        true,
        false,
    );
    clear_route_limits(&dir, client);
    (200, status(&dir, &settings, client))
}

pub async fn rotate(state: &StandaloneState, client: &str) -> (u16, Value) {
    let dir = &state.backend.state_dir;
    let settings = crate::storage::load_settings(dir).unwrap_or(json!({}));
    let list = configured_locations(&settings, client);
    let current = state_lock()
        .lock()
        .ok()
        .and_then(|m| m.get(client).map(|e| e.location.clone()))
        .filter(|s| !s.is_empty());
    let next = pick_location(client, &list, current.as_deref())
        .or_else(|| (client == "windscribe").then(|| "best".to_owned()));
    connect(state, client, next).await
}

pub fn disconnect(state: &StandaloneState, client: &str, force: bool) -> Value {
    let dir = &state.backend.state_dir;
    if (force || is_owned(dir, client))
        && let Some(exe) = installed_exe(client)
    {
        let (ok, _) = run_cli(&exe, &["disconnect"]);
        if ok {
            mark_owned(dir, client, false);
        }
    }
    if let Ok(mut map) = state_lock().lock() {
        let e = map.entry(client.to_owned()).or_default();
        e.connected = false;
        e.busy = false;
        e.egress = None;
    }
    ensure_managed_route(
        dir,
        client,
        display_name(client),
        &format!("{client}://local"),
        false,
        true,
    );
    let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
    status(dir, &s, client)
}

pub fn stop_owned_sync(state_dir: &Path) {
    for client in ["mullvad", "windscribe"] {
        if is_owned(state_dir, client)
            && let Some(exe) = installed_exe(client)
        {
            let (ok, _) = run_cli(&exe, &["disconnect"]);
            if ok {
                mark_owned(state_dir, client, false);
            }
        }
        if let Ok(mut map) = state_lock().lock()
            && let Some(e) = map.get_mut(client)
        {
            e.connected = false;
            e.busy = false;
            e.egress = None;
        }
    }
}
