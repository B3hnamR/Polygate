//! Native Rust multi-region Psiphon manager (`psiphon-tunnel-core`).
//! Ports `backend/psiphon.ts`: merged bundle config, per-region local SOCKS5 processes,
//! JSON notice parsing (`AvailableEgressRegions`, `Tunnels`, `Error`/`Alert`),
//! exit IP tracing, node-list refresh, managed route sync, and round-robin exit selection.
#![allow(dead_code)]
pub(super) use super::native_psiphon_group::*;
use super::native_server::StandaloneState;
use super::native_vpn_common::{
    ensure_managed_route, find_psiphon_bundle, free_port, hide_window, now_ms, trace_via_socks,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const BASE_PORT: u16 = 47100;
pub(super) const ROUTE_ID: &str = "psiphon";
pub(super) const PSIPHON_KNOWN: &[&str] = &[
    "BE", "CA", "CH", "DE", "DK", "ES", "FR", "GB", "IE", "IN", "IT", "JP", "NL", "NO", "PL", "SE",
    "SG", "US",
];

pub(super) struct PsiphonInst {
    pub(super) region: String,
    pub(super) port: u16,
    pub(super) state: String,
    pub(super) exit_ip: String,
    pub(super) location: String,
    pub(super) started_at: u64,
    pub(super) ready_at: u64,
    pub(super) failures: u32,
    pub(super) renewed_at: Vec<u64>,
    pub(super) error: String,
    pub(super) child: Option<Child>,
}

#[derive(Default)]
pub(super) struct PsiphonState {
    pub(super) instances: HashMap<String, PsiphonInst>,
    pub(super) rr: usize,
    pub(super) busy: String,
    pub(super) last_error: String,
    pub(super) epoch: u64,
    #[cfg(test)]
    pub(super) test_port: Option<u16>,
}

pub(super) fn runtime() -> &'static Mutex<PsiphonState> {
    static RT: OnceLock<Mutex<PsiphonState>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(PsiphonState::default()))
}

#[cfg(test)]
pub fn set_test_port(port: Option<u16>) {
    if let Ok(mut rt) = runtime().lock() {
        rt.test_port = port;
    }
}

pub(super) fn is_valid_region(r: &str) -> bool {
    r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase())
}

fn region_dir(state_dir: &Path, region: &str) -> PathBuf {
    state_dir.join("psiphon").join(region.to_ascii_lowercase())
}

pub(super) fn store_dir(dir: &Path) -> PathBuf {
    dir.join("ca.psiphon.PsiphonTunnel.tunnel-core")
}

pub(super) fn copy_dir_recursive(src: &Path, dst: &Path) {
    let Ok(entries) = std::fs::read_dir(src) else {
        return;
    };
    let _ = std::fs::create_dir_all(dst);
    for entry in entries.flatten() {
        let p = entry.path();
        let target = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir_recursive(&p, &target);
        } else {
            let _ = std::fs::copy(&p, &target);
        }
    }
}

pub(super) fn cfg_regions(settings: &Value) -> Vec<String> {
    settings
        .pointer("/psiphon/regions")
        .and_then(Value::as_array)
        .map(|a| {
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for item in a {
                if let Some(s) = item.as_str() {
                    let up = s.trim().to_ascii_uppercase();
                    if is_valid_region(&up) && seen.insert(up.clone()) {
                        out.push(up);
                    }
                }
            }
            out
        })
        .unwrap_or_default()
}

pub(super) fn cfg_enabled(settings: &Value) -> bool {
    settings
        .pointer("/psiphon/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub(super) fn cfg_mode(settings: &Value) -> &'static str {
    if settings.pointer("/psiphon/mode").and_then(Value::as_str) == Some("single") {
        "single"
    } else {
        "spread"
    }
}

pub(super) fn cfg_pinned(settings: &Value) -> String {
    settings
        .pointer("/psiphon/pinned")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| is_valid_region(s))
        .unwrap_or_default()
}

pub(super) fn save_available_regions(state_dir: &Path, reported: &[String], replace: bool) {
    let valid: Vec<String> = reported
        .iter()
        .map(|r| r.trim().to_ascii_uppercase())
        .filter(|r| is_valid_region(r))
        .collect();
    if valid.is_empty() {
        return;
    }
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(root) = s.as_object_mut() {
            let psi = root.entry("psiphon").or_insert_with(|| json!({}));
            if let Some(obj) = psi.as_object_mut() {
                let mut set = BTreeSet::new();
                if !replace
                    && let Some(prev) = obj.get("available").and_then(Value::as_array)
                {
                    for v in prev.iter().filter_map(Value::as_str) {
                        let up = v.to_ascii_uppercase();
                        if is_valid_region(&up) {
                            set.insert(up);
                        }
                    }
                }
                for r in valid {
                    set.insert(r);
                }
                obj.insert(
                    "available".into(),
                    json!(set.into_iter().collect::<Vec<_>>()),
                );
                if replace {
                    obj.insert("updatedAt".into(), json!(now_ms()));
                }
            }
        }
        Ok::<_, ()>(())
    });
}

pub fn build_merged_psiphon_config(
    bundle_dir: &Path,
    data_dir: &Path,
    port: u16,
    region: Option<&str>,
) -> Result<Value, String> {
    if port < 1024 {
        return Err("invalid_port".to_owned());
    }
    let raw = std::fs::read_to_string(bundle_dir.join("psiphon.json"))
        .map_err(|e| format!("Cannot read psiphon.json: {e}"))?;
    let mut cfg: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid psiphon.json: {e}"))?;
    let obj = cfg
        .as_object_mut()
        .ok_or_else(|| "psiphon.json must be an object".to_owned())?;
    obj.insert(
        "DataRootDirectory".into(),
        json!(data_dir.to_string_lossy().into_owned()),
    );
    obj.insert("LocalSocksProxyPort".into(), json!(port));
    obj.insert("DisableLocalHTTPProxy".into(), json!(true));
    obj.insert("DisableRemoteServerListFetcher".into(), json!(true));
    obj.insert("EnableUpgradeDownload".into(), json!(false));
    obj.insert("EnableFeedbackUpload".into(), json!(false));
    obj.insert("EstablishTunnelTimeoutSeconds".into(), json!(0));
    if let Some(r) = region.map(str::trim).filter(|s| !s.is_empty()) {
        let up = r.to_ascii_uppercase();
        if !is_valid_region(&up) {
            return Err("invalid_region".to_owned());
        }
        obj.insert("EgressRegion".into(), json!(up));
    } else {
        obj.remove("EgressRegion");
    }
    Ok(cfg)
}

fn spawn_notice_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    state_dir: PathBuf,
    region: String,
    port: u16,
    epoch: u64,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(notice) = serde_json::from_str::<Value>(&line) else {
                let msg = line.trim();
                if !msg.is_empty() && let Ok(mut rt) = runtime().lock() && rt.epoch == epoch && let Some(inst) = rt.instances.get_mut(&region) && inst.error.is_empty() {
                    inst.error = msg.chars().take(300).collect();
                }
                continue;
            };
            let ntype = notice
                .get("noticeType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let data = notice.get("data").unwrap_or(&Value::Null);
            match ntype {
                "AvailableEgressRegions" => {
                    if let Some(arr) = data.get("regions").and_then(Value::as_array) {
                        let regs: Vec<String> = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        save_available_regions(&state_dir, &regs, false);
                    }
                }
                "Tunnels" => {
                    let count = data.get("count").and_then(Value::as_u64).unwrap_or(0);
                    let mut should_trace = false;
                    if let Ok(mut rt) = runtime().lock()
                        && rt.epoch == epoch
                        && let Some(inst) = rt.instances.get_mut(&region)
                    {
                        if count > 0 {
                            let first = inst.ready_at == 0;
                            inst.state = "ready".to_owned();
                            inst.ready_at = now_ms();
                            inst.error.clear();
                            should_trace = first || inst.exit_ip.is_empty();
                        } else if inst.state == "ready" {
                            inst.state = "reconnecting".to_owned();
                        }
                    }
                    if should_trace {
                        let reg = region.clone();
                        tokio::spawn(async move {
                            if let Some(eg) = trace_via_socks(port, 20_000).await
                                && let Ok(mut rt) = runtime().lock()
                                && rt.epoch == epoch
                                && let Some(inst) = rt.instances.get_mut(&reg)
                            {
                                inst.exit_ip = eg.ip;
                                inst.location = eg.loc;
                            }
                        });
                    }
                }
                "Error" | "Alert" => {
                    if let Some(msg) = data.get("message").and_then(Value::as_str) {
                        let clipped: String = msg.chars().take(300).collect();
                        if let Ok(mut rt) = runtime().lock()
                            && rt.epoch == epoch
                            && let Some(inst) = rt.instances.get_mut(&region)
                        {
                            inst.error = clipped;
                        }
                    }
                }
                _ => {}
            }
        }
    });
}

pub(super) fn start_region(state_dir: &Path, region: &str, fresh: bool) -> Result<(), String> {
    let (core, bundle_dir) = find_psiphon_bundle().ok_or_else(|| {
        "The Psiphon client is not installed in resources/psiphon (needs psiphon-tunnel-core, psiphon.json, and server-list.dat).".to_owned()
    })?;
    let dir = region_dir(state_dir, region);
    if fresh {
        let _ = std::fs::remove_dir_all(store_dir(&dir));
    }
    let nodes_store = store_dir(&state_dir.join("psiphon").join("nodes"));
    if nodes_store.is_dir() && !store_dir(&dir).exists() {
        copy_dir_recursive(&nodes_store, &store_dir(&dir));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let (port, epoch, prev_renewed_at) = {
        let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
        let mut prev_renewed = Vec::new();
        if let Some(mut old) = rt.instances.remove(region) {
            prev_renewed = old.renewed_at;
            if let Some(mut c) = old.child.take() {
                let _ = c.start_kill();
            }
        }
        let avoid: HashSet<u16> = rt.instances.values().map(|i| i.port).collect();
        let port = free_port(BASE_PORT, &avoid)?;
        (port, rt.epoch, prev_renewed)
    };

    let cfg = build_merged_psiphon_config(&bundle_dir, &dir, port, Some(region))?;
    let cfg_path = dir.join("polygate.config");
    std::fs::write(&cfg_path, cfg.to_string()).map_err(|e| e.to_string())?;
    super::native_vpn_common::restrict_file_perms(&cfg_path);

    let mut cmd = Command::new(&core);
    cmd.arg("-config")
        .arg(&cfg_path)
        .arg("-serverList")
        .arg(bundle_dir.join("server-list.dat"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    hide_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("The Psiphon client could not start: {e}"))?;
    super::native_vpn_common::bind_child_to_job(&child);
    if let Some(out) = child.stdout.take() {
        spawn_notice_reader(out, state_dir.to_path_buf(), region.to_owned(), port, epoch);
    }
    if let Some(err) = child.stderr.take() {
        spawn_notice_reader(err, state_dir.to_path_buf(), region.to_owned(), port, epoch);
    }
    let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
    rt.instances.insert(
        region.to_owned(),
        PsiphonInst {
            region: region.to_owned(),
            port,
            state: "starting".to_owned(),
            exit_ip: String::new(),
            location: String::new(),
            started_at: now_ms(),
            ready_at: 0,
            failures: 0,
            renewed_at: prev_renewed_at,
            error: String::new(),
            child: Some(child),
        },
    );
    Ok(())
}

pub(super) fn stop_all_sync() {
    if let Ok(mut rt) = runtime().lock() {
        rt.epoch = rt.epoch.wrapping_add(1);
        for (_, mut inst) in rt.instances.drain() {
            if let Some(mut c) = inst.child.take() {
                let _ = c.start_kill();
            }
        }
    }
}

pub async fn connect(state: &StandaloneState) -> (u16, Value) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if !cfg_enabled(&settings) {
        return (
            400,
            json!({ "ok": false, "error": "Psiphon is turned off. Turn it on first." }),
        );
    }
    if find_psiphon_bundle().is_none() {
        return (
            503,
            json!({
                "ok": false,
                "installed": false,
                "error": "The Psiphon client is not installed in resources/psiphon.",
            }),
        );
    }
    let regions = cfg_regions(&settings);
    if regions.is_empty() {
        return (
            400,
            json!({ "ok": false, "error": "Choose at least one region." }),
        );
    }
    super::psiphon_opencode_pool::stop_sync();
    if let Ok(mut rt) = runtime().lock() {
        if !rt.busy.is_empty() {
            return (
                409,
                json!({ "ok": false, "error": format!("Psiphon is busy ({}). Try again in a moment.", rt.busy) }),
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
        }
    }
    let mut first_err: Option<String> = None;
    for r in &regions {
        let already = runtime()
            .lock()
            .ok()
            .is_some_and(|rt| rt.instances.get(r).is_some_and(|i| i.state != "failed"));
        if !already
            && let Err(e) = start_region(&state.backend.state_dir, r, false)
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
        "Psiphon",
        "psiphon://local",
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
    super::psiphon_opencode_pool::stop_sync();
    stop_all_sync();
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Psiphon",
        "psiphon://local",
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
    let reg = region.trim().to_ascii_uppercase();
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
            json!({ "ok": false, "error": format!("{target} is not one of the chosen regions") }),
        );
    }
    if !runtime()
        .lock()
        .ok()
        .is_some_and(|rt| rt.instances.contains_key(&target))
    {
        return (
            409,
            json!({ "ok": false, "error": format!("Psiphon {target} is not running. Connect Psiphon first.") }),
        );
    }
    if let Err(e) = start_region(&state.backend.state_dir, &target, true) {
        return (502, json!({ "ok": false, "error": e }));
    }
    let mut doc = status(&settings);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub async fn update_nodes(state: &StandaloneState) -> (u16, Value) {
    let Some((core, bundle_dir)) = find_psiphon_bundle() else {
        return (
            503,
            json!({ "ok": false, "installed": false, "error": "The Psiphon client is not installed in resources/psiphon." }),
        );
    };
    if let Ok(mut rt) = runtime().lock() {
        if !rt.busy.is_empty() {
            return (
                409,
                json!({ "ok": false, "error": format!("Psiphon is busy ({}). Try again in a moment.", rt.busy) }),
            );
        }
        rt.busy = "updating nodes".to_owned();
        rt.last_error.clear();
    }
    let nodes_dir = state.backend.state_dir.join("psiphon").join("nodes");
    let _ = std::fs::remove_dir_all(store_dir(&nodes_dir));
    let _ = std::fs::create_dir_all(&nodes_dir);
    let avoid: HashSet<u16> = runtime()
        .lock()
        .ok()
        .map(|rt| rt.instances.values().map(|i| i.port).collect())
        .unwrap_or_default();
    let res: Result<Vec<String>, String> = async {
        let port = free_port(BASE_PORT + 90, &avoid)?;
        let cfg = build_merged_psiphon_config(&bundle_dir, &nodes_dir, port, None)?;
        let cfg_path = nodes_dir.join("polygate.config");
        std::fs::write(&cfg_path, cfg.to_string()).map_err(|e| e.to_string())?;
        super::native_vpn_common::restrict_file_perms(&cfg_path);
        let mut cmd = Command::new(&core);
        cmd.arg("-config")
            .arg(&cfg_path)
            .arg("-serverList")
            .arg(bundle_dir.join("server-list.dat"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        hide_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        super::native_vpn_common::bind_child_to_job(&child);
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(256);
        if let Some(out) = child.stdout.take() {
            let tx_out = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if tx_out.send(line).await.is_err() {
                        break;
                    }
                }
            });
        }
        if let Some(err) = child.stderr.take() {
            let tx_err = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if tx_err.send(line).await.is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut regions: Vec<String> = Vec::new();
        let mut connected = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let mut post_connect: Option<tokio::time::Instant> = None;
        loop {
            let target_end = post_connect.unwrap_or(deadline).min(deadline);
            if tokio::time::Instant::now() >= target_end {
                break;
            }
            match tokio::time::timeout_at(target_end, rx.recv()).await {
                Ok(Some(line)) => {
                    if let Ok(n) = serde_json::from_str::<Value>(&line) {
                        match n.get("noticeType").and_then(Value::as_str) {
                            Some("AvailableEgressRegions") => {
                                if let Some(arr) =
                                    n.pointer("/data/regions").and_then(Value::as_array)
                                {
                                    regions = arr
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect();
                                }
                            }
                            Some("Tunnels")
                                if n.pointer("/data/count").and_then(Value::as_u64)
                                    .unwrap_or(0)
                                    > 0
                                    && !connected =>
                            {
                                connected = true;
                                post_connect = Some(
                                    tokio::time::Instant::now() + Duration::from_secs(15),
                                );
                            }
                            _ => {}
                        }
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
        let _ = child.start_kill();
        if !connected && regions.is_empty() {
            return Err("Psiphon could not connect to update its servers. Check this computer's connection and try again.".to_owned());
        }
        Ok(regions)
    }
    .await;

    if let Ok(mut rt) = runtime().lock() {
        rt.busy.clear();
    }
    match res {
        Ok(regions) => {
            save_available_regions(&state.backend.state_dir, &regions, true);
            let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            for r in cfg_regions(&fresh) {
                let running = runtime().lock().ok().is_some_and(|rt| rt.instances.contains_key(&r));
                if !running {
                    let _ = std::fs::remove_dir_all(store_dir(&region_dir(&state.backend.state_dir, &r)));
                }
            }
            let mut doc = status(&fresh);
            if let Some(o) = doc.as_object_mut() {
                o.insert("ok".into(), json!(true));
            }
            (200, doc)
        }
        Err(e) => {
            if let Ok(mut rt) = runtime().lock() {
                rt.last_error = e.clone();
            }
            (502, json!({ "ok": false, "error": e }))
        }
    }
}

pub fn apply_settings(state: &StandaloneState, patch: Value) -> (u16, Value) {
    let Some(obj) = patch.as_object() else {
        return (400, json!({ "error": "bad_json" }));
    };
    let mut next_enabled = true;
    let mut next_regions = Vec::new();
    let res = crate::storage::update_settings(&state.backend.state_dir, |s| {
        let root = s.as_object_mut().ok_or("corrupt_settings")?;
        let psi = root.entry("psiphon").or_insert_with(|| json!({}));
        let dst = psi.as_object_mut().ok_or("corrupt_settings")?;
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
                    let arr = v.as_array().ok_or("Regions must be a list")?;
                    let mut clean = Vec::new();
                    let mut seen = BTreeSet::new();
                    for item in arr {
                        let up = item.as_str().unwrap_or("").trim().to_ascii_uppercase();
                        if !is_valid_region(&up) {
                            return Err("Invalid region code");
                        }
                        if seen.insert(up.clone()) {
                            clean.push(up);
                        }
                    }
                    dst.insert("regions".into(), json!(clean));
                }
                "pinned" => {
                    let p = v.as_str().unwrap_or("").trim().to_ascii_uppercase();
                    if !p.is_empty() && !is_valid_region(&p) {
                        return Err("Invalid pinned region code");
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
                super::psiphon_opencode_pool::stop_sync();
                stop_all_sync();
                ensure_managed_route(
                    &state.backend.state_dir,
                    ROUTE_ID,
                    "Psiphon",
                    "psiphon://local",
                    false,
                    true,
                );
            } else {
                let running_any = runtime()
                    .lock()
                    .ok()
                    .is_some_and(|rt| !rt.instances.is_empty());
                if running_any {
                    let unwanted: Vec<String> = runtime()
                        .lock()
                        .ok()
                        .map(|rt| {
                            rt.instances
                                .keys()
                                .filter(|k| !next_regions.contains(k))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    for k in unwanted {
                        if let Ok(mut rt) = runtime().lock()
                            && let Some(mut inst) = rt.instances.remove(&k)
                            && let Some(mut c) = inst.child.take()
                        {
                            let _ = c.start_kill();
                        }
                    }
                    for r in &next_regions {
                        let exists = runtime()
                            .lock()
                            .ok()
                            .is_some_and(|rt| rt.instances.contains_key(r));
                        if !exists {
                            let _ = start_region(&state.backend.state_dir, r, false);
                        }
                    }
                    if next_regions.is_empty() {
                        ensure_managed_route(&state.backend.state_dir, ROUTE_ID, "Psiphon", "psiphon://local", false, true);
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
