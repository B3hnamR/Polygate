//! Native Rust multi-location Surfshark manager (`wireproxy`).
//! Ports `backend/surfshark.ts`: public server list fetching & parsing, X25519 key validation,
//! per-location `wireproxy.conf` with `/32` address, `DNS = 162.252.172.57`, `MTU = 1280`,
//! handshake detection with `trace_via_socks`, immediate secret file deletion after tunnel up,
//! managed route lifecycle, and round-robin exit selection.
#![allow(dead_code)]
pub(super) use super::native_surfshark_ops::*;
use super::native_vpn_common::{
    find_wireproxy, free_port, hide_window, is_valid_wg_key, now_ms, restrict_file_perms,
    spent_until_for, trace_via_socks,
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
pub(super) const ROUTE_ID: &str = "surfshark";
const DEFAULT_ADDRESS: &str = "10.14.0.2/16";
const DNS: &str = "162.252.172.57";
const WG_PORT: u16 = 51820;
const MTU: u16 = 1280;
pub(super) const LIST_URLS: &[&str] = &[
    "https://api.surfshark.com/v4/server/clusters/generic",
    "https://api.surfshark.com/v3/server/clusters",
];

pub(super) struct SurfsharkInst {
    pub(super) region: String,
    pub(super) port: u16,
    pub(super) state: String,
    pub(super) exit_ip: String,
    pub(super) location: String,
    pub(super) started_at: u64,
    pub(super) ready_at: u64,
    pub(super) error: String,
    pub(super) handshake: bool,
    pub(super) child: Option<Child>,
}

#[derive(Default)]
pub(super) struct SurfsharkState {
    pub(super) instances: HashMap<String, SurfsharkInst>,
    pub(super) rr: usize,
    pub(super) busy: String,
    pub(super) last_error: String,
    pub(super) epoch: u64,
    #[cfg(test)]
    pub(super) test_port: Option<u16>,
}

pub(super) fn runtime() -> &'static Mutex<SurfsharkState> {
    static RT: OnceLock<Mutex<SurfsharkState>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(SurfsharkState::default()))
}

#[cfg(test)]
pub fn set_test_port(port: Option<u16>) {
    if let Ok(mut rt) = runtime().lock() {
        rt.test_port = port;
    }
}

pub(super) fn is_valid_id(id: &str) -> bool {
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

pub(super) fn drop_conf(state_dir: &Path, region: &str) {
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

pub(super) fn cfg_enabled(settings: &Value) -> bool {
    settings
        .pointer("/surfshark/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub(super) fn cfg_mode(settings: &Value) -> &'static str {
    if settings.pointer("/surfshark/mode").and_then(Value::as_str) == Some("single") {
        "single"
    } else {
        "spread"
    }
}

pub(super) fn cfg_pinned(settings: &Value) -> String {
    settings
        .pointer("/surfshark/pinned")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| is_valid_id(s))
        .unwrap_or_default()
}

pub(super) fn cfg_regions(settings: &Value) -> Vec<String> {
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

pub(super) fn cfg_servers(settings: &Value) -> Vec<Value> {
    settings
        .pointer("/surfshark/servers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub(super) fn find_server<'a>(servers: &'a [Value], id: &str) -> Option<&'a Value> {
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
                        if let Ok(mut rt) = runtime().lock()
                            && rt.epoch == epoch
                            && let Some(inst) = rt.instances.get_mut(&reg)
                            && inst.state != "ready"
                        {
                            inst.state = "failed".to_owned();
                            inst.error = "WireGuard handshake succeeded, but traffic trace failed after 3 attempts.".to_owned();
                            if let Some(mut c) = inst.child.take() {
                                let _ = c.start_kill();
                            }
                            drop_conf(&sd, &reg);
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

pub(super) fn start_region(state_dir: &Path, settings: &Value, region: &str) -> Result<(), String> {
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
    restrict_file_perms(&cp);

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
    super::native_vpn_common::bind_child_to_job(&child);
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

pub(super) fn stop_all_sync(state_dir: &Path) {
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
    let skip_spent = settings
        .pointer("/surfshark/skip")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let now = now_ms();
    let ready: Vec<u16> = wanted
        .iter()
        .filter_map(|r| {
            let i = rt.instances.get(r)?;
            if i.state != "ready" {
                return None;
            }
            if skip_spent && spent_until_for(settings, "surfshark", &i.exit_ip, now) > 0 {
                return None;
            }
            Some(i.port)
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

