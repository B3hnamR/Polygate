//! Native Rust multi-location Surfshark manager (`wireproxy`).
//! Ports `backend/surfshark.ts`: public server list fetching & parsing, X25519 key validation,
//! per-location `wireproxy.conf` with `/32` address, `DNS = 162.252.172.57`, `MTU = 1280`,
//! handshake detection with `trace_via_socks`, immediate secret file deletion after tunnel up,
//! managed route lifecycle, and round-robin exit selection.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use super::native_vpn_common::{
    ensure_managed_route, find_wireproxy, free_port, hide_window, is_valid_wg_key, now_ms,
    trace_via_socks,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const BASE_PORT: u16 = 47400;
const ROUTE_ID: &str = "surfshark";
const DEFAULT_ADDRESS: &str = "10.14.0.2/16";
const DNS: &str = "162.252.172.57";
const WG_PORT: u16 = 51820;
const MTU: u16 = 1280;
const LIST_URLS: &[&str] = &[
    "https://api.surfshark.com/v4/server/clusters/generic",
    "https://api.surfshark.com/v3/server/clusters",
];

struct SurfsharkInst {
    region: String,
    port: u16,
    state: String,
    exit_ip: String,
    location: String,
    started_at: u64,
    ready_at: u64,
    error: String,
    handshake: bool,
    child: Option<Child>,
}

#[derive(Default)]
struct SurfsharkState {
    instances: HashMap<String, SurfsharkInst>,
    rr: usize,
    busy: String,
    last_error: String,
    epoch: u64,
    #[cfg(test)]
    test_port: Option<u16>,
}

fn runtime() -> &'static Mutex<SurfsharkState> {
    static RT: OnceLock<Mutex<SurfsharkState>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(SurfsharkState::default()))
}

#[cfg(test)]
pub fn set_test_port(port: Option<u16>) {
    if let Ok(mut rt) = runtime().lock() {
        rt.test_port = port;
    }
}

fn is_valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (2..=40).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn is_surfshark_host(host: &str) -> bool {
    if let Some(prefix) = host.strip_suffix(".prod.surfshark.com") {
        !prefix.is_empty()
            && prefix
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    } else {
        false
    }
}

fn region_dir(state_dir: &Path, region: &str) -> PathBuf {
    state_dir.join("surfshark").join(region)
}

fn conf_path(state_dir: &Path, region: &str) -> PathBuf {
    region_dir(state_dir, region).join("wireproxy.conf")
}

fn drop_conf(state_dir: &Path, region: &str) {
    let _ = std::fs::remove_file(conf_path(state_dir, region));
}

fn sanitize_output(line: &str) -> String {
    line.split_whitespace()
        .map(|tok| {
            if tok.len() >= 42
                && tok
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            {
                "•••"
            } else {
                tok
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parses Surfshark's public cluster list with exact parity to `backend/surfshark.ts:87-97`.
pub fn parse_servers(list: &Value) -> Vec<Value> {
    let Some(arr) = list.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    for s in arr {
        let host = s
            .get("connectionName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let pub_key = s
            .get("pubKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !is_surfshark_host(host) || !is_valid_wg_key(pub_key) {
            continue;
        }
        let id = host.split('.').next().unwrap_or("");
        if !is_valid_id(id) || !seen.insert(id.to_owned()) {
            continue;
        }
        let country = s
            .get("country")
            .and_then(Value::as_str)
            .filter(|x| !x.is_empty())
            .unwrap_or(id);
        let country_code = s
            .get("countryCode")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase()
            .chars()
            .take(2)
            .collect::<String>();
        let location = s.get("location").and_then(Value::as_str).unwrap_or("");
        let mut row = json!({
            "id": id,
            "host": host,
            "pubKey": pub_key,
            "country": country,
            "countryCode": country_code,
            "location": location,
        });
        if let Some(load) = s.get("load").and_then(Value::as_f64)
            && load.is_finite()
        {
            row["load"] = json!(load);
        }
        out.push(row);
    }
    out.sort_by(|a, b| {
        let ca = a.get("country").and_then(Value::as_str).unwrap_or("");
        let cb = b.get("country").and_then(Value::as_str).unwrap_or("");
        ca.cmp(cb).then_with(|| {
            let la = a.get("location").and_then(Value::as_str).unwrap_or("");
            let lb = b.get("location").and_then(Value::as_str).unwrap_or("");
            la.cmp(lb)
        })
    });
    out
}

pub fn build_surfshark_wireproxy_conf(
    private_key: &str,
    address: &str,
    server_pub_key: &str,
    host: &str,
    port: u16,
) -> Result<String, &'static str> {
    if port < 1024 {
        return Err("invalid_port");
    }
    if !is_valid_wg_key(private_key) || !is_valid_wg_key(server_pub_key) {
        return Err("invalid_wireguard_key");
    }
    if !is_surfshark_host(host) {
        return Err("invalid_host");
    }
    let raw_addr = if address.trim().is_empty() {
        DEFAULT_ADDRESS
    } else {
        address.trim()
    };
    let clean_ip = raw_addr.split('/').next().unwrap_or("10.14.0.2").trim();
    if clean_ip.parse::<std::net::Ipv4Addr>().is_err() {
        return Err("invalid_address");
    }
    Ok(format!(
        "[Interface]\nAddress = {clean_ip}/32\nPrivateKey = {}\nDNS = {DNS}\nMTU = {MTU}\n\n[Peer]\nPublicKey = {}\nEndpoint = {host}:{WG_PORT}\nAllowedIPs = 0.0.0.0/0\nPersistentKeepalive = 25\n\n[Socks5]\nBindAddress = 127.0.0.1:{port}\n",
        private_key.trim(),
        server_pub_key.trim(),
    ))
}

fn cfg_enabled(settings: &Value) -> bool {
    settings
        .pointer("/surfshark/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn cfg_mode(settings: &Value) -> &'static str {
    if settings.pointer("/surfshark/mode").and_then(Value::as_str) == Some("single") {
        "single"
    } else {
        "spread"
    }
}

fn cfg_pinned(settings: &Value) -> String {
    settings
        .pointer("/surfshark/pinned")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| is_valid_id(s))
        .unwrap_or_default()
}

fn cfg_regions(settings: &Value) -> Vec<String> {
    settings
        .pointer("/surfshark/regions")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    let lo = s.trim().to_ascii_lowercase();
                    if is_valid_id(&lo) && seen.insert(lo.clone()) {
                        out.push(lo);
                    }
                }
            }
            out
        })
        .unwrap_or_default()
}

fn cfg_servers(settings: &Value) -> Vec<Value> {
    settings
        .pointer("/surfshark/servers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn find_server<'a>(servers: &'a [Value], id: &str) -> Option<&'a Value> {
    servers
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
}

fn spawn_log_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    state_dir: PathBuf,
    region: String,
    port: u16,
    epoch: u64,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let lower = line.to_ascii_lowercase();
            if lower.contains("received handshake response") {
                let mut should_trace = false;
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                    && let Some(inst) = rt.instances.get_mut(&region)
                    && !inst.handshake
                {
                    inst.handshake = true;
                    should_trace = true;
                }
                if should_trace {
                    let sd = state_dir.clone();
                    let reg = region.clone();
                    tokio::spawn(async move {
                        for _ in 0..3 {
                            if let Some(eg) = trace_via_socks(port, 20_000).await {
                                if let Ok(mut rt) = runtime().lock()
                                    && rt.epoch == epoch
                                    && let Some(inst) = rt.instances.get_mut(&reg)
                                {
                                    inst.state = "ready".to_owned();
                                    inst.exit_ip = eg.ip;
                                    inst.location = eg.loc;
                                    inst.error.clear();
                                    if inst.ready_at == 0 {
                                        inst.ready_at = now_ms();
                                    }
                                    // Private key config is no longer needed once tunnel is up.
                                    drop_conf(&sd, &reg);
                                }
                                return;
                            }
                        }
                    });
                }
            } else if !line.contains("DEBUG")
                && (lower.contains("error")
                    || lower.contains("failed")
                    || lower.contains("could not")
                    || lower.contains("unable"))
            {
                let msg: String = sanitize_output(&line).chars().take(300).collect();
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                    && let Some(inst) = rt.instances.get_mut(&region)
                {
                    inst.error = msg;
                }
            }
        }
    });
}

fn start_region(state_dir: &Path, settings: &Value, region: &str) -> Result<(), String> {
    let bin = find_wireproxy().ok_or_else(|| {
        "The WireGuard client (wireproxy) is not installed in resources/surfshark.".to_owned()
    })?;
    let priv_key = settings
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    if priv_key.is_empty() {
        return Err("Save your Surfshark key pair first.".to_owned());
    }
    let servers = cfg_servers(settings);
    let server = find_server(&servers, region).ok_or_else(|| {
        format!("{region} is not in Surfshark's server list. Press Update servers.")
    })?;
    let host = server.get("host").and_then(Value::as_str).unwrap_or("");
    let pub_key = server.get("pubKey").and_then(Value::as_str).unwrap_or("");
    let address = settings
        .pointer("/surfshark/address")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_ADDRESS);

    let (port, epoch) = {
        let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
        if let Some(mut old) = rt.instances.remove(region)
            && let Some(mut c) = old.child.take()
        {
            let _ = c.start_kill();
        }
        let avoid: HashSet<u16> = rt.instances.values().map(|i| i.port).collect();
        (free_port(BASE_PORT, &avoid)?, rt.epoch)
    };

    let ini = build_surfshark_wireproxy_conf(priv_key, address, pub_key, host, port)?;
    let dir = region_dir(state_dir, region);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let cp = conf_path(state_dir, region);
    std::fs::write(&cp, ini).map_err(|e| e.to_string())?;

    let mut cmd = Command::new(&bin);
    cmd.arg("-c")
        .arg(&cp)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    hide_window(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            drop_conf(state_dir, region);
            return Err(format!("The WireGuard client could not start: {e}"));
        }
    };
    if let Some(out) = child.stdout.take() {
        spawn_log_reader(out, state_dir.to_path_buf(), region.to_owned(), port, epoch);
    }
    if let Some(err) = child.stderr.take() {
        spawn_log_reader(err, state_dir.to_path_buf(), region.to_owned(), port, epoch);
    }
    let sd_t = state_dir.to_path_buf();
    let rg_t = region.to_owned();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(45)).await;
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
            && let Some(inst) = rt.instances.get_mut(&rg_t)
            && inst.state == "starting"
            && !inst.handshake
        {
            inst.state = "failed".to_owned();
            inst.error = "No WireGuard handshake in 45s (check UDP 51820 or key pair).".to_owned();
            if let Some(mut c) = inst.child.take() {
                let _ = c.start_kill();
            }
            drop_conf(&sd_t, &rg_t);
        }
    });

    let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
    rt.instances.insert(
        region.to_owned(),
        SurfsharkInst {
            region: region.to_owned(),
            port,
            state: "starting".to_owned(),
            exit_ip: String::new(),
            location: String::new(),
            started_at: now_ms(),
            ready_at: 0,
            error: String::new(),
            handshake: false,
            child: Some(child),
        },
    );
    Ok(())
}

fn stop_all_sync(state_dir: &Path) {
    if let Ok(mut rt) = runtime().lock() {
        rt.epoch = rt.epoch.wrapping_add(1);
        let keys: Vec<String> = rt.instances.keys().cloned().collect();
        for (_, mut inst) in rt.instances.drain() {
            if let Some(mut c) = inst.child.take() {
                let _ = c.start_kill();
            }
        }
        for k in keys {
            drop_conf(state_dir, &k);
        }
    }
}

pub fn pick_live_port(settings: &Value) -> Option<u16> {
    let rt = runtime().lock().ok()?;
    #[cfg(test)]
    if let Some(p) = rt.test_port {
        return Some(p);
    }
    if !cfg_enabled(settings) {
        return None;
    }
    let regions = cfg_regions(settings);
    let wanted: Vec<String> = if cfg_mode(settings) == "single" {
        let p = cfg_pinned(settings);
        let target = if !p.is_empty() {
            p
        } else {
            regions.first().cloned().unwrap_or_default()
        };
        if target.is_empty() {
            Vec::new()
        } else {
            vec![target]
        }
    } else {
        regions
    };
    let ready: Vec<u16> = wanted
        .iter()
        .filter_map(|r| {
            let i = rt.instances.get(r)?;
            (i.state == "ready").then_some(i.port)
        })
        .collect();
    if ready.is_empty() {
        return None;
    }
    if cfg_mode(settings) == "single" {
        return Some(ready[0]);
    }
    let idx = rt.rr;
    drop(rt);
    if let Ok(mut rt_mut) = runtime().lock() {
        rt_mut.rr = rt_mut.rr.wrapping_add(1);
    }
    Some(ready[idx % ready.len()])
}

/// Returns sorted `(region, port, exit_ip)` for all ready Surfshark instances.
pub fn ready_regions_with_info() -> Vec<(String, u16, String)> {
    let Ok(rt) = runtime().lock() else {
        return Vec::new();
    };
    let mut rows: Vec<(String, u16, String)> = rt
        .instances
        .values()
        .filter(|i| i.state == "ready" && i.port > 0)
        .map(|i| (i.region.clone(), i.port, i.exit_ip.clone()))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

pub async fn update_servers(state: &StandaloneState) -> (u16, Value) {
    if let Ok(mut rt) = runtime().lock() {
        if !rt.busy.is_empty() {
            return (
                409,
                json!({ "ok": false, "error": format!("Surfshark is busy ({}). Try again in a moment.", rt.busy) }),
            );
        }
        rt.busy = "updating servers".to_owned();
        rt.last_error.clear();
    }
    let mut last_err = String::new();
    let mut parsed: Vec<Value> = Vec::new();
    for url in LIST_URLS {
        match state
            .backend
            .client
            .get(*url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(doc) => {
                    let list = parse_servers(&doc);
                    if !list.is_empty() {
                        parsed = list;
                        break;
                    }
                    last_err = "the list was empty".to_owned();
                }
                Err(e) => last_err = e.to_string(),
            },
            Ok(resp) => last_err = format!("HTTP {}", resp.status().as_u16()),
            Err(e) => last_err = e.to_string(),
        }
    }
    if let Ok(mut rt) = runtime().lock() {
        rt.busy.clear();
    }
    if parsed.is_empty() {
        let msg = format!(
            "Surfshark's server list could not be read ({last_err}). Check this computer's connection and try again."
        );
        if let Ok(mut rt) = runtime().lock() {
            rt.last_error = msg.clone();
        }
        return (502, json!({ "ok": false, "error": msg }));
    }
    let offered: HashSet<String> = parsed
        .iter()
        .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
        if let Some(root) = s.as_object_mut() {
            let sf = root.entry("surfshark").or_insert_with(|| json!({}));
            if let Some(obj) = sf.as_object_mut() {
                obj.insert("servers".into(), Value::Array(parsed.clone()));
                obj.insert("updatedAt".into(), json!(now_ms()));
                let keep_regs: Vec<String> = obj
                    .get("regions")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .filter(|r| offered.contains(*r))
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let pin = obj
                    .get("pinned")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !offered.contains(&pin) {
                    obj.insert(
                        "pinned".into(),
                        json!(keep_regs.first().cloned().unwrap_or_default()),
                    );
                }
                obj.insert("regions".into(), json!(keep_regs));
            }
        }
        Ok::<_, ()>(())
    });
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub async fn connect(state: &StandaloneState) -> (u16, Value) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if !cfg_enabled(&settings) {
        return (
            400,
            json!({ "ok": false, "error": "Surfshark is turned off. Turn it on first." }),
        );
    }
    if find_wireproxy().is_none() {
        return (
            503,
            json!({ "ok": false, "installed": false, "error": "The WireGuard client (wireproxy) is not installed in resources/surfshark." }),
        );
    }
    if settings
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return (
            400,
            json!({ "ok": false, "error": "Save your Surfshark key pair first." }),
        );
    }
    let servers = cfg_servers(&settings);
    if servers.is_empty() {
        return (
            400,
            json!({ "ok": false, "error": "Press Update servers first, to load Surfshark's locations." }),
        );
    }
    let regions = cfg_regions(&settings);
    if regions.is_empty() {
        return (
            400,
            json!({ "ok": false, "error": "Choose at least one location." }),
        );
    }
    if let Ok(mut rt) = runtime().lock() {
        if !rt.busy.is_empty() {
            return (
                409,
                json!({ "ok": false, "error": format!("Surfshark is busy ({}). Try again in a moment.", rt.busy) }),
            );
        }
        rt.busy = "connecting".to_owned();
        rt.last_error.clear();
        let unwanted: Vec<String> = rt
            .instances
            .keys()
            .filter(|k| !regions.contains(k))
            .cloned()
            .collect();
        for k in unwanted {
            if let Some(mut inst) = rt.instances.remove(&k)
                && let Some(mut c) = inst.child.take()
            {
                let _ = c.start_kill();
            }
            drop_conf(&state.backend.state_dir, &k);
        }
    }
    let mut first_err: Option<String> = None;
    for r in &regions {
        let already = runtime()
            .lock()
            .ok()
            .is_some_and(|rt| rt.instances.get(r).is_some_and(|i| i.state != "failed"));
        if !already
            && let Err(e) = start_region(&state.backend.state_dir, &settings, r)
            && first_err.is_none()
        {
            first_err = Some(e);
        }
    }
    if let Ok(mut rt) = runtime().lock() {
        rt.busy.clear();
        if let Some(ref e) = first_err {
            rt.last_error = e.clone();
        }
    }
    if let Some(e) = first_err {
        return (502, json!({ "ok": false, "error": e }));
    }
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Surfshark",
        "surfshark://local",
        true,
        false,
    );
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub fn disconnect(state: &StandaloneState) -> Value {
    stop_all_sync(&state.backend.state_dir);
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Surfshark",
        "surfshark://local",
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

pub async fn renew(state: &StandaloneState, region: &str) -> (u16, Value) {
    let reg = region.trim().to_ascii_lowercase();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let regions = cfg_regions(&settings);
    let target = if reg.is_empty() {
        regions.first().cloned().unwrap_or_default()
    } else {
        reg
    };
    if target.is_empty() || !regions.contains(&target) {
        return (
            400,
            json!({ "ok": false, "error": format!("{target} is not one of the chosen locations") }),
        );
    }
    if !runtime()
        .lock()
        .ok()
        .is_some_and(|rt| rt.instances.contains_key(&target))
    {
        return (
            409,
            json!({ "ok": false, "error": format!("Surfshark {target} is not running. Connect Surfshark first.") }),
        );
    }
    if let Err(e) = start_region(&state.backend.state_dir, &settings, &target) {
        return (502, json!({ "ok": false, "error": e }));
    }
    let mut doc = status(&settings);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub fn apply_settings(state: &StandaloneState, patch: Value) -> (u16, Value) {
    let Some(obj) = patch.as_object() else {
        return (400, json!({ "error": "bad_json" }));
    };
    let mut next_enabled = true;
    let mut next_regions = Vec::new();
    let res = crate::storage::update_settings(&state.backend.state_dir, |s| {
        let root = s.as_object_mut().ok_or("corrupt_settings")?;
        let sf = root.entry("surfshark").or_insert_with(|| json!({}));
        let dst = sf.as_object_mut().ok_or("corrupt_settings")?;
        for (k, v) in obj {
            match k.as_str() {
                "mode" => {
                    let m = v.as_str().unwrap_or("");
                    if !matches!(m, "spread" | "single") {
                        return Err("Mode must be spread or single");
                    }
                    dst.insert("mode".into(), json!(m));
                }
                "regions" => {
                    let arr = v.as_array().ok_or("Locations must be a list")?;
                    let mut clean = Vec::new();
                    let mut seen = BTreeSet::new();
                    for item in arr {
                        let lo = item.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        if !is_valid_id(&lo) {
                            return Err("Invalid Surfshark location");
                        }
                        if seen.insert(lo.clone()) {
                            clean.push(lo);
                        }
                    }
                    dst.insert("regions".into(), json!(clean));
                }
                "pinned" => {
                    let p = v.as_str().unwrap_or("").trim().to_ascii_lowercase();
                    if !p.is_empty() && !is_valid_id(&p) {
                        return Err("Invalid pinned Surfshark location");
                    }
                    dst.insert("pinned".into(), json!(p));
                }
                "enabled" | "autoStart" | "skip" | "renew" => {
                    dst.insert(k.clone(), json!(v.as_bool().unwrap_or(false)));
                }
                _ => {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        next_enabled = dst.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        next_regions = dst
            .get("regions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if dst.get("mode").and_then(Value::as_str) == Some("single") {
            let p = dst
                .get("pinned")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !next_regions.contains(&p) {
                dst.insert(
                    "pinned".into(),
                    json!(next_regions.first().cloned().unwrap_or_default()),
                );
            }
        }
        Ok::<_, &'static str>(())
    });
    match res {
        Ok(Ok(())) => {
            if !next_enabled {
                stop_all_sync(&state.backend.state_dir);
                ensure_managed_route(&state.backend.state_dir, ROUTE_ID, "Surfshark", "surfshark://local", false, true);
            } else {
                let running_any = runtime().lock().ok().is_some_and(|rt| !rt.instances.is_empty());
                if running_any {
                    let unwanted: Vec<String> = runtime().lock().ok()
                        .map(|rt| rt.instances.keys().filter(|k| !next_regions.contains(k)).cloned().collect())
                        .unwrap_or_default();
                    for k in unwanted {
                        if let Ok(mut rt) = runtime().lock()
                            && let Some(mut inst) = rt.instances.remove(&k)
                            && let Some(mut c) = inst.child.take()
                        { let _ = c.start_kill(); }
                        drop_conf(&state.backend.state_dir, &k);
                    }
                    if next_regions.is_empty() {
                        ensure_managed_route(&state.backend.state_dir, ROUTE_ID, "Surfshark", "surfshark://local", false, true);
                    }
                }
            }
            let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mut doc = status(&fresh);
            if let Some(o) = doc.as_object_mut() {
                o.insert("ok".into(), json!(true));
            }
            (200, doc)
        }
        Ok(Err(e)) => (400, json!({ "error": e })),
        Err(_) => (500, json!({ "error": "save_failed" })),
    }
}

pub fn status(settings: &Value) -> Value {
    let installed = find_wireproxy().is_some();
    let cfg = settings.get("surfshark");
    let servers = cfg_servers(settings);
    let regions = cfg_regions(settings);
    let pub_key = cfg
        .and_then(|c| c.get("publicKey").or_else(|| c.pointer("/keys/publicKey")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let has_keys = !pub_key.is_empty()
        || cfg
            .and_then(|c| c.get("privateKey"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());

    let (running, live, busy, last_error, region_rows) = runtime()
        .lock()
        .map(|rt| {
            let live = rt
                .instances
                .values()
                .filter(|i| i.state == "ready")
                .count();
            let rows: Vec<Value> = regions
                .iter()
                .map(|r| {
                    let s = find_server(&servers, r);
                    let country = s
                        .and_then(|x| x.get("country").and_then(Value::as_str))
                        .unwrap_or(r);
                    let loc = s
                        .and_then(|x| x.get("location").and_then(Value::as_str))
                        .unwrap_or("");
                    if let Some(i) = rt.instances.get(r) {
                        json!({
                            "region": r,
                            "country": country,
                            "location": loc,
                            "state": i.state,
                            "port": i.port,
                            "exitIp": i.exit_ip,
                            "since": i.ready_at,
                            "usedUpUntil": super::native_vpn_common::spent_until_for(settings, "surfshark", &i.exit_ip, now_ms()),
                            "kiloUntil": 0,
                            "checking": "",
                            "error": if i.state == "failed" { i.error.as_str() } else { "" },
                        })
                    } else {
                        json!({
                            "region": r,
                            "country": country,
                            "location": loc,
                            "state": "stopped",
                            "port": 0,
                            "exitIp": "",
                            "since": 0,
                            "usedUpUntil": 0,
                            "kiloUntil": 0,
                            "checking": "",
                            "error": "",
                        })
                    }
                })
                .collect();
            (
                !rt.instances.is_empty(),
                live,
                rt.busy.clone(),
                rt.last_error.clone(),
                rows,
            )
        })
        .unwrap_or_default();

    let public_servers: Vec<Value> = servers
        .iter()
        .map(|s| {
            json!({
                "id": s.get("id").cloned().unwrap_or(json!("")),
                "country": s.get("country").cloned().unwrap_or(json!("")),
                "countryCode": s.get("countryCode").cloned().unwrap_or(json!("")),
                "location": s.get("location").cloned().unwrap_or(json!("")),
                "load": s.get("load").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();

    let route = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(ROUTE_ID))
        });
    let active_route = settings
        .get("routeId")
        .and_then(Value::as_str)
        .unwrap_or("direct");

    json!({
        "installed": installed,
        "problem": if installed {
            ""
        } else {
            "The WireGuard client (wireproxy) is not installed in resources/surfshark."
        },
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "busy": busy,
        "lastError": last_error,
        "running": running,
        "live": live,
        "keys": { "saved": has_keys, "publicKey": pub_key },
        "config": {
            "enabled": cfg_enabled(settings),
            "autoStart": cfg.and_then(|c| c.get("autoStart")).and_then(Value::as_bool).unwrap_or(false),
            "regions": regions,
            "mode": cfg_mode(settings),
            "pinned": cfg_pinned(settings),
            "skip": cfg.and_then(|c| c.get("skip")).and_then(Value::as_bool).unwrap_or(true),
            "renew": cfg.and_then(|c| c.get("renew")).and_then(Value::as_bool).unwrap_or(true),
        },
        "servers": public_servers,
        "updatedAt": cfg.and_then(|c| c.get("updatedAt")).and_then(Value::as_u64).unwrap_or(0),
        "regions": region_rows,
        "spent": super::native_vpn_common::spent_count_for(settings, "surfshark", now_ms()),
        "route": {
            "exists": route.is_some(),
            "enabled": route.is_some_and(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(false)),
            "inUse": active_route == ROUTE_ID,
        },
    })
}
