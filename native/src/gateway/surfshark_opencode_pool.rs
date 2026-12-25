//! Standalone Surfshark OpenCode Auto-Pool module.
//! Strictly isolated from manual Surfshark regions and the locked OpenCode Free bridge.
//!
//! When enabled (`settings.surfsharkOpencodePool.enabled == true`):
//! 1. Picks `size` (default 20, clamped 4..=40) random Surfshark regions and connects them via `wireproxy`.
//! 2. Probes each connected node on the locked OpenCode Free bridge (`deepseek-v4.1-flash-free`).
//! 3. Promotes the first answering node to `active` (in use) and puts the rest in `standby` (waiting pool).
//! 4. Continuously reconnects non-working/spent nodes in the background (and swaps to fresh regions
//!    after 2 failed/same-IP reconnects), promoting newly working exits back into the pool.
#![allow(dead_code)]
#[path = "surfshark_opencode_pool_worker.rs"]
mod worker;
use super::native_server::StandaloneState;
use super::native_surfshark::ROUTE_ID;
use super::native_vpn_common::{ExitScope, GroupExitPick, find_wireproxy, mark_spent, now_ms};
use axum::{body::Body, http::{Method, StatusCode}, response::Response};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokio::process::Child;
use worker::start_background;

const POOL_PORT_BASE: u16 = 47600;
const DEFAULT_POOL_SIZE: usize = 20;
const MIN_POOL_SIZE: usize = 4;
const MAX_POOL_SIZE: usize = 40;
const DEFAULT_ADDRESS: &str = "10.14.0.2/16";
const BURN_COOLDOWN_MS: u64 = 20 * 60_000;
const SPENT_TTL_MS: u64 = 6 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoolPhase {
    Idle,
    Connecting,
    Probing,
    Running,
}

impl PoolPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Probing => "probing",
            Self::Running => "running",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeRole {
    Connecting,
    Testing,
    Active,
    Standby,
    Recycling,
}

impl NodeRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Testing => "testing",
            Self::Active => "active",
            Self::Standby => "standby",
            Self::Recycling => "recycling",
        }
    }
}

#[derive(Debug, Clone)]
struct ServerSpec {
    id: String,
    host: String,
    pub_key: String,
    country: String,
    location: String,
}

struct PoolNode {
    spec: ServerSpec,
    port: u16,
    exit_ip: String,
    role: NodeRole,
    latency_ms: u64,
    reconnect_attempts: u32,
    same_ip_count: u32,
    failures: u32,
    note: String,
    updated_at: u64,
    conf_path: PathBuf,
    child: Option<Child>,
}

impl PoolNode {
    fn kill_and_clean(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.start_kill();
        }
        if !self.conf_path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.conf_path);
        }
        self.port = 0;
    }

    fn to_json(&self) -> Value {
        json!({
            "region": self.spec.id,
            "country": self.spec.country,
            "location": self.spec.location,
            "exitIp": self.exit_ip,
            "port": self.port,
            "role": self.role.as_str(),
            "latencyMs": self.latency_ms,
            "attempts": self.reconnect_attempts,
            "sameIpCount": self.same_ip_count,
            "note": self.note,
            "updatedAt": self.updated_at,
        })
    }
}

impl Drop for PoolNode {
    fn drop(&mut self) {
        self.kill_and_clean();
    }
}

struct PoolRuntime {
    epoch: u64,
    running: bool,
    phase: PoolPhase,
    size: usize,
    active: Option<String>,
    standby: VecDeque<String>,
    nodes: HashMap<String, PoolNode>,
    used_ports: HashSet<u16>,
    burned_regions: HashMap<String, u64>,
    rotations: u64,
    recovered: u64,
    last_action: String,
    last_error: String,
}

impl Default for PoolRuntime {
    fn default() -> Self {
        Self {
            epoch: 0,
            running: false,
            phase: PoolPhase::Idle,
            size: DEFAULT_POOL_SIZE,
            active: None,
            standby: VecDeque::new(),
            nodes: HashMap::new(),
            used_ports: HashSet::new(),
            burned_regions: HashMap::new(),
            rotations: 0,
            recovered: 0,
            last_action: String::new(),
            last_error: String::new(),
        }
    }
}

fn runtime() -> &'static Mutex<PoolRuntime> {
    static RT: OnceLock<Mutex<PoolRuntime>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(PoolRuntime::default()))
}

pub fn cfg_enabled(settings: &Value) -> bool {
    settings
        .pointer("/surfsharkOpencodePool/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn cfg_size(settings: &Value) -> usize {
    settings
        .pointer("/surfsharkOpencodePool/size")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_POOL_SIZE, |n| {
            (n as usize).clamp(MIN_POOL_SIZE, MAX_POOL_SIZE)
        })
}

pub fn is_active() -> bool {
    runtime().lock().ok().is_some_and(|rt| rt.running)
}

pub fn live_count() -> usize {
    runtime().lock().ok().map_or(0, |rt| {
        rt.nodes
            .values()
            .filter(|n| n.port > 0 && !n.exit_ip.is_empty())
            .count()
    })
}

pub fn ready_count(scope: ExitScope) -> usize {
    let Ok(rt) = runtime().lock() else {
        return 0;
    };
    if scope == ExitScope::OpenCode {
        let act = rt
            .active
            .as_deref()
            .is_some_and(|id| rt.nodes.get(id).is_some_and(|n| n.port > 0));
        let wait = rt
            .standby
            .iter()
            .filter(|id| rt.nodes.get(*id).is_some_and(|n| n.port > 0))
            .count();
        usize::from(act) + wait
    } else {
        rt.nodes
            .values()
            .filter(|n| n.port > 0 && !n.exit_ip.is_empty())
            .count()
    }
}

pub fn ready_regions_with_info() -> Vec<(String, u16, String)> {
    let Ok(rt) = runtime().lock() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if let Some(id) = rt.active.as_deref()
        && let Some(n) = rt.nodes.get(id)
        && n.port > 0
    {
        rows.push((n.spec.id.clone(), n.port, n.exit_ip.clone()));
    }
    for id in &rt.standby {
        if let Some(n) = rt.nodes.get(id)
            && n.port > 0
        {
            rows.push((n.spec.id.clone(), n.port, n.exit_ip.clone()));
        }
    }
    rows
}

pub fn pick_exit(tried: &HashSet<String>, scope: ExitScope) -> Option<GroupExitPick> {
    let rt = runtime().lock().ok()?;
    if !rt.running {
        return None;
    }
    if let Some(id) = rt.active.as_deref()
        && !tried.contains(id)
        && let Some(n) = rt.nodes.get(id)
        && n.port > 0
    {
        return Some(GroupExitPick {
            region: n.spec.id.clone(),
            port: n.port,
            exit_ip: n.exit_ip.clone(),
        });
    }
    for id in &rt.standby {
        if !tried.contains(id)
            && let Some(n) = rt.nodes.get(id)
            && n.port > 0
        {
            return Some(GroupExitPick {
                region: n.spec.id.clone(),
                port: n.port,
                exit_ip: n.exit_ip.clone(),
            });
        }
    }
    if scope != ExitScope::OpenCode {
        for n in rt.nodes.values() {
            if n.port > 0 && !n.exit_ip.is_empty() && !tried.contains(&n.spec.id) {
                return Some(GroupExitPick {
                    region: n.spec.id.clone(),
                    port: n.port,
                    exit_ip: n.exit_ip.clone(),
                });
            }
        }
    }
    None
}

fn promote_next_active_locked(rt: &mut PoolRuntime) {
    if rt.active.is_some() {
        return;
    }
    while let Some(next_id) = rt.standby.pop_front() {
        if let Some(node) = rt.nodes.get_mut(&next_id)
            && node.port > 0
        {
            node.role = NodeRole::Active;
            node.updated_at = now_ms();
            rt.last_action = format!("Promoted {next_id} to active exit");
            rt.active = Some(next_id);
            return;
        }
    }
}

fn demote_to_recycling_locked(rt: &mut PoolRuntime, region: &str, note: &str) -> Option<String> {
    let was_active = rt.active.as_deref() == Some(region);
    if was_active {
        rt.active = None;
    }
    rt.standby.retain(|id| id != region);
    let ip = if let Some(node) = rt.nodes.get_mut(region) {
        node.role = NodeRole::Recycling;
        node.failures = 0;
        node.note = note.to_owned();
        node.updated_at = now_ms();
        Some(node.exit_ip.clone())
    } else {
        None
    };
    if was_active {
        rt.rotations = rt.rotations.saturating_add(1);
        promote_next_active_locked(rt);
    }
    ip
}

fn insert_working_locked(rt: &mut PoolRuntime, region: &str, latency_ms: u64, recovered: bool) {
    rt.standby.retain(|id| id != region);
    let take_active = rt.active.is_none() || rt.active.as_deref() == Some(region);
    if let Some(node) = rt.nodes.get_mut(region) {
        node.latency_ms = latency_ms;
        node.reconnect_attempts = 0;
        node.same_ip_count = 0;
        node.failures = 0;
        node.updated_at = now_ms();
        if take_active {
            node.role = NodeRole::Active;
            node.note = "In use for OpenCode Free".to_owned();
            rt.active = Some(region.to_owned());
        } else {
            node.role = NodeRole::Standby;
            node.note = "Verified · waiting in pool".to_owned();
            rt.standby.push_back(region.to_owned());
        }
        if recovered {
            rt.recovered = rt.recovered.saturating_add(1);
            rt.last_action = format!("Recovered {region} ({} ms) into pool", latency_ms);
        }
    }
}

pub fn record_ok(region: &str) {
    if let Ok(mut rt) = runtime().lock()
        && let Some(node) = rt.nodes.get_mut(region)
    {
        node.failures = 0;
        node.updated_at = now_ms();
    }
}

pub fn record_spent(state_dir: &Path, region: &str, ttl_ms: u64, now: u64) {
    let ip = runtime()
        .lock()
        .ok()
        .and_then(|mut rt| {
            demote_to_recycling_locked(
                &mut rt,
                region,
                "Used up on OpenCode · queued for reconnect",
            )
        })
        .unwrap_or_default();
    if !ip.is_empty() {
        mark_spent(state_dir, ROUTE_ID, &ip, ttl_ms, now);
    }
}

pub fn record_failed(region: &str) {
    if let Ok(mut rt) = runtime().lock() {
        let should_demote = if let Some(node) = rt.nodes.get_mut(region) {
            node.failures = node.failures.saturating_add(1);
            node.failures >= 2
        } else {
            false
        };
        if should_demote {
            let _ = demote_to_recycling_locked(
                &mut rt,
                region,
                "Connection error · queued for reconnect",
            );
        }
    }
}

pub fn rotate_active_now() -> Result<(), String> {
    let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
    if !rt.running {
        return Err("OpenCode Auto-Pool is not running.".to_owned());
    }
    if rt.standby.is_empty() {
        return Err("No other verified exit is waiting in the pool yet.".to_owned());
    }
    if let Some(current) = rt.active.clone() {
        let _ = demote_to_recycling_locked(&mut rt, &current, "Rotated manually · reconnecting");
    } else {
        promote_next_active_locked(&mut rt);
    }
    Ok(())
}

pub fn unavailable_reason() -> String {
    let Ok(rt) = runtime().lock() else {
        return "Surfshark OpenCode Auto-Pool is unavailable.".to_owned();
    };
    match rt.phase {
        PoolPhase::Idle => "Surfshark OpenCode Auto-Pool is stopped.".to_owned(),
        PoolPhase::Connecting => {
            "Surfshark OpenCode Auto-Pool is connecting random locations.".to_owned()
        }
        PoolPhase::Probing => {
            "Surfshark OpenCode Auto-Pool is testing locations on OpenCode Free.".to_owned()
        }
        PoolPhase::Running => {
            let rec = rt
                .nodes
                .values()
                .filter(|n| n.role == NodeRole::Recycling)
                .count();
            format!(
                "No verified Surfshark Auto-Pool exit is ready right now ({rec} reconnecting for fresh IPs)."
            )
        }
    }
}

pub fn route_detail() -> String {
    let Ok(rt) = runtime().lock() else {
        return "Auto-Pool".to_owned();
    };
    match rt.phase {
        PoolPhase::Idle => "Auto-Pool stopped".to_owned(),
        PoolPhase::Connecting => format!("Auto-Pool · connecting {} locations", rt.size),
        PoolPhase::Probing => format!("Auto-Pool · testing {} locations", rt.nodes.len()),
        PoolPhase::Running => {
            let rec = rt
                .nodes
                .values()
                .filter(|n| n.role == NodeRole::Recycling)
                .count();
            let act = rt.active.as_deref().unwrap_or("none");
            format!("Auto-Pool · active {act} · {} waiting · {rec} recycling", rt.standby.len())
        }
    }
}

pub fn stop_sync() {
    let Ok(mut rt) = runtime().lock() else {
        return;
    };
    rt.epoch = rt.epoch.wrapping_add(1);
    rt.running = false;
    rt.phase = PoolPhase::Idle;
    rt.active = None;
    rt.standby.clear();
    for (_, mut node) in rt.nodes.drain() {
        node.kill_and_clean();
    }
    rt.used_ports.clear();
    rt.last_action = "Stopped Auto-Pool".to_owned();
}

pub fn status(settings: &Value) -> Value {
    let installed = find_wireproxy().is_some();
    let has_keys = settings
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let enabled = cfg_enabled(settings);
    let cfg_sz = cfg_size(settings);
    let Ok(rt) = runtime().lock() else {
        return json!({ "enabled": enabled, "size": cfg_sz, "running": false, "phase": "idle" });
    };
    let active = rt
        .active
        .as_deref()
        .and_then(|id| rt.nodes.get(id))
        .map(PoolNode::to_json);
    let standby: Vec<Value> = rt
        .standby
        .iter()
        .filter_map(|id| rt.nodes.get(id))
        .map(PoolNode::to_json)
        .collect();
    let mut testing = Vec::new();
    let mut connecting = Vec::new();
    let mut recycling = Vec::new();
    for n in rt.nodes.values() {
        match n.role {
            NodeRole::Testing => testing.push(n.to_json()),
            NodeRole::Connecting => connecting.push(n.to_json()),
            NodeRole::Recycling => recycling.push(n.to_json()),
            NodeRole::Active | NodeRole::Standby => {}
        }
    }
    testing.sort_by(|a, b| a["region"].as_str().cmp(&b["region"].as_str()));
    connecting.sort_by(|a, b| a["region"].as_str().cmp(&b["region"].as_str()));
    recycling.sort_by(|a, b| a["region"].as_str().cmp(&b["region"].as_str()));
    let route_in_use = settings.get("routeId").and_then(Value::as_str) == Some(ROUTE_ID);
    json!({
        "enabled": enabled,
        "installed": installed,
        "keysSaved": has_keys,
        "surfsharkEnabled": settings.pointer("/surfshark/enabled").and_then(Value::as_bool).unwrap_or(true),
        "routeInUse": route_in_use,
        "size": if rt.running { rt.size } else { cfg_sz },
        "running": rt.running,
        "phase": rt.phase.as_str(),
        "active": active,
        "standby": standby,
        "testing": testing,
        "connecting": connecting,
        "recycling": recycling,
        "counts": {
            "total": rt.nodes.len(),
            "active": usize::from(rt.active.is_some()),
            "standby": standby.len(),
            "testing": testing.len(),
            "connecting": connecting.len(),
            "recycling": recycling.len(),
        },
        "rotations": rt.rotations,
        "recovered": rt.recovered,
        "lastAction": rt.last_action,
        "lastError": rt.last_error,
    })
}

pub fn maybe_auto_start(state: StandaloneState) {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if !cfg_enabled(&s) {
        return;
    }
    let sf_enabled = s
        .pointer("/surfshark/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let has_keys = s
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .is_some_and(|k| !k.trim().is_empty());
    let should_start = s
        .pointer("/surfshark/autoStart")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || s.get("routeId").and_then(Value::as_str) == Some(ROUTE_ID);
    if sf_enabled && has_keys && should_start && find_wireproxy().is_some() {
        let _ = start_background(state);
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    let dir = &state.backend.state_dir;
    match (method, path) {
        (&Method::GET, "/admin/surfshark/opencode-pool/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(&s)))
        }
        (&Method::POST, "/admin/surfshark/opencode-pool/toggle") => {
            let bytes = axum::body::to_bytes(body, 64 * 1024)
                .await
                .unwrap_or_default();
            let v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
            let current = crate::storage::load_settings(dir).unwrap_or(json!({}));
            let want_enabled = v
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| cfg_enabled(&current));
            let want_size = v
                .get("size")
                .and_then(Value::as_u64)
                .map_or_else(|| cfg_size(&current), |n| (n as usize).clamp(MIN_POOL_SIZE, MAX_POOL_SIZE));
            let _ = crate::storage::update_settings(dir, |s| {
                if let Some(root) = s.as_object_mut() {
                    root.insert(
                        "surfsharkOpencodePool".into(),
                        json!({ "enabled": want_enabled, "size": want_size }),
                    );
                }
                Ok::<_, ()>(())
            });
            if want_enabled {
                if let Err(err) = start_background(state.clone()) {
                    let _ = crate::storage::update_settings(dir, |s| {
                        if let Some(root) = s.as_object_mut() {
                            root.insert(
                                "surfsharkOpencodePool".into(),
                                json!({ "enabled": false, "size": want_size }),
                            );
                        }
                        Ok::<_, ()>(())
                    });
                    return Some(super::direct::json_response(
                        StatusCode::BAD_REQUEST,
                        json!({ "ok": false, "error": err }),
                    ));
                }
            } else {
                stop_sync();
            }
            let fresh = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(&fresh)))
        }
        (&Method::POST, "/admin/surfshark/opencode-pool/rotate") => {
            if let Err(err) = rotate_active_now() {
                return Some(super::direct::json_response(
                    StatusCode::CONFLICT,
                    json!({ "ok": false, "error": err }),
                ));
            }
            let fresh = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(&fresh)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_node(id: &str, port: u16, ip: &str, role: NodeRole) -> PoolNode {
        PoolNode {
            spec: ServerSpec {
                id: id.into(),
                host: format!("{id}.prod.surfshark.com"),
                pub_key: "AAAA".into(),
                country: "Test".into(),
                location: id.into(),
            },
            port,
            exit_ip: ip.into(),
            role,
            latency_ms: 1000,
            reconnect_attempts: 0,
            same_ip_count: 0,
            failures: 0,
            note: String::new(),
            updated_at: 0,
            conf_path: PathBuf::new(),
            child: None,
        }
    }

    #[test]
    fn active_standby_fifo_promotion_and_strict_opencode_pick() {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        stop_sync();
        {
            let mut rt = runtime().lock().unwrap();
            rt.running = true;
            rt.phase = PoolPhase::Running;
            rt.size = 20;
            rt.nodes.insert("r1".into(), test_node("r1", 47601, "1.1.1.1", NodeRole::Testing));
            rt.nodes.insert("r2".into(), test_node("r2", 47602, "2.2.2.2", NodeRole::Testing));
            rt.nodes.insert("r3".into(), test_node("r3", 47603, "3.3.3.3", NodeRole::Recycling));
            insert_working_locked(&mut rt, "r1", 900, false);
            insert_working_locked(&mut rt, "r2", 1100, false);
        }

        assert_eq!(ready_count(ExitScope::OpenCode), 2);
        assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().region, "r1");
        let mut tried = HashSet::new();
        tried.insert("r1".to_owned());
        assert_eq!(pick_exit(&tried, ExitScope::OpenCode).unwrap().region, "r2");
        tried.insert("r2".to_owned());
        assert!(pick_exit(&tried, ExitScope::OpenCode).is_none());

        rotate_active_now().unwrap();
        assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().region, "r2");
        assert_eq!(ready_count(ExitScope::OpenCode), 1);

        record_failed("r2");
        assert_eq!(ready_count(ExitScope::OpenCode), 1);
        record_failed("r2");
        assert_eq!(ready_count(ExitScope::OpenCode), 0);

        let snap = status(&json!({ "surfsharkOpencodePool": { "enabled": true, "size": 99 } }));
        assert_eq!(cfg_size(&json!({ "surfsharkOpencodePool": { "size": 99 } })), MAX_POOL_SIZE);
        assert_eq!(cfg_size(&json!({ "surfsharkOpencodePool": { "size": 1 } })), MIN_POOL_SIZE);
        assert_eq!(snap["counts"]["recycling"], 3);
        stop_sync();
    }
}
