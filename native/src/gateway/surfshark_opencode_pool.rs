//! Standalone Surfshark OpenCode Auto-Pool v2 module.
//! Strictly isolated from manual Surfshark regions and the locked OpenCode Free bridge.
//!
//! When enabled (`settings.surfsharkOpencodePool.enabled == true`):
//! 1. Shuffles the full Surfshark catalog into a circular `RegionDeck` and connects `size` (default 20)
//!    locations via `wireproxy`.
//! 2. Probes each connected node on the locked OpenCode Free bridge using a dynamically resolved free model.
//! 3. Keeps 1 sticky lowest-latency `active` exit and a latency-sorted `standby` bench up to `standbyTarget` (default 8).
//! 4. Parks unused recyclers when the bench is full (`standby_full`), wakes instantly via `Notify`,
//!    skips burned/duplicate `/24` subnets immediately, checks standby liveness & 45-min freshness,
//!    diagnoses uniform 0/N failures, and backs off cleanly on global outages or full-deck exhaustion.
#![allow(dead_code)]
#[path = "surfshark_opencode_pool_deck.rs"]
mod deck;
#[path = "surfshark_opencode_pool_worker.rs"]
mod worker;
use super::native_server::StandaloneState;
use super::native_surfshark::ROUTE_ID;
use super::native_vpn_common::{ExitScope, GroupExitPick, find_wireproxy, mark_spent, now_ms};
use axum::{body::Body, http::{Method, StatusCode}, response::Response};
use deck::{BackoffState, PREFERRED_PROBE_MODEL, RegionDeck, subnet_24};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::process::Child;
use tokio::sync::Notify;
use worker::start_background;

const POOL_PORT_BASE: u16 = 47600;
const DEFAULT_POOL_SIZE: usize = 20;
const MIN_POOL_SIZE: usize = 4;
const MAX_POOL_SIZE: usize = 40;
const DEFAULT_STANDBY_TARGET: usize = 8;
const MIN_STANDBY_TARGET: usize = 2;
const MAX_STANDBY_TARGET: usize = 20;
const DEFAULT_ADDRESS: &str = "10.14.0.2/16";
const BURN_COOLDOWN_MS: u64 = 20 * 60_000;
const SUBNET_COOLDOWN_MS: u64 = 30 * 60_000;
const SPENT_TTL_MS: u64 = 6 * 3_600_000;
const STANDBY_STALE_MS: u64 = 45 * 60_000;
const MODEL_RECHECK_MS: u64 = 2 * 60_000;
const SWEEP_DIAGNOSE_AFTER: u32 = 18;
const ACTIVE_DRAIN_GRACE_MS: u64 = 60_000;
const HANDSHAKE_COOLDOWN_SHORT_MS: u64 = 20_000;
const HANDSHAKE_COOLDOWN_LONG_MS: u64 = 45_000;

/// Hard cap on how long a drain can be extended by in-flight requests.
pub(super) const INFLIGHT_HARD_CAP_MS: u64 = 5 * 60_000;

/// RAII lease that keeps a demoted/draining tunnel alive until its response body ends.
pub struct ExitLease {
    region: Option<String>,
}

impl Drop for ExitLease {
    fn drop(&mut self) {
        if let Some(region) = self.region.take() {
            release_in_flight(&region);
        }
    }
}

pub fn lease_exit(region: &str) -> Option<ExitLease> {
    let mut rt = runtime().lock().ok()?;
    let node = rt.nodes.get_mut(region)?;
    node.in_flight = node.in_flight.saturating_add(1);
    Some(ExitLease { region: Some(region.to_owned()) })
}

fn release_in_flight(region: &str) {
    if let Ok(mut rt) = runtime().lock() {
        if let Some(node) = rt.nodes.get_mut(region) {
            node.in_flight = node.in_flight.saturating_sub(1);
        }
    }
}

struct LeasedStream<S> {
    inner: S,
    _lease: ExitLease,
}

impl<S: futures_util::Stream + Unpin> futures_util::Stream for LeasedStream<S> {
    type Item = S::Item;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Wraps an upstream response body so the pool sees the exit as in-flight until the
/// body is fully consumed or the client disconnects.
pub fn lease_body(body: axum::body::Body, region: &str) -> axum::body::Body {
    let Some(lease) = lease_exit(region) else {
        return body;
    };
    axum::body::Body::from_stream(LeasedStream {
        inner: body.into_data_stream(),
        _lease: lease,
    })
}

pub(super) type StderrLog = Arc<Mutex<String>>;

pub fn record_stream_failure(state: &StandaloneState, region: &str, reason: &str) {
    let Ok(mut rt) = runtime().lock() else {
        return;
    };
    let Some(node) = rt.nodes.get_mut(region) else {
        return;
    };
    if !matches!(node.role, NodeRole::Active | NodeRole::Standby) {
        return;
    }
    node.failures = node.failures.saturating_add(1);
    node.note = format!("{reason} · rotating away");
    node.updated_at = now_ms();
    if demote_to_recycling_locked(&mut rt, region, reason).is_some() {
        log_event(
            state,
            "warn",
            format!("Rotating away from {region} after {reason} · retrying on next exit"),
        );
    }
}

pub(super) fn log_event(state: &StandaloneState, level: &str, message: String) {
    state.events.push(super::native_diagnostics::LogEvent {
        id: 0,
        ts_ms: now_ms(),
        level: level.to_owned(),
        tag: "Surfshark".to_owned(),
        message: format!("Auto-Pool: {message}"),
        status: None,
        provider: None,
    });
}

pub(super) fn wake_notify() -> &'static Notify {
    static WAKE: OnceLock<Notify> = OnceLock::new();
    WAKE.get_or_init(Notify::new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoolPhase {
    Idle,
    Connecting,
    Probing,
    Running,
    StandbyFull,
    Sweeping,
    Backoff,
}

impl PoolPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Probing => "probing",
            Self::Running => "running",
            Self::StandbyFull => "standby_full",
            Self::Sweeping => "sweeping",
            Self::Backoff => "backoff",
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
    subnet: String,
    role: NodeRole,
    latency_ms: u64,
    verified_at: u64,
    drain_until: u64,
    reconnect_attempts: u32,
    same_ip_count: u32,
    failures: u32,
    note: String,
    updated_at: u64,
    conf_path: PathBuf,
    child: Option<Child>,
    stderr: Option<StderrLog>,
    in_flight: usize,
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

    fn stderr_tail(&self) -> String {
        self.stderr
            .as_ref()
            .and_then(|b| b.lock().ok().map(|s| s.clone()))
            .filter(|s| !s.is_empty())
            .map(|s| format!(" · stderr: {s}"))
            .unwrap_or_default()
    }

    fn to_json(&self) -> Value {
        json!({
            "region": self.spec.id,
            "country": self.spec.country,
            "location": self.spec.location,
            "exitIp": self.exit_ip,
            "subnet": if self.subnet.is_empty() { String::new() } else { format!("{}.0/24", self.subnet) },
            "port": self.port,
            "role": self.role.as_str(),
            "latencyMs": self.latency_ms,
            "verifiedAt": self.verified_at,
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
    standby_target: usize,
    active: Option<String>,
    standby: VecDeque<String>,
    nodes: HashMap<String, PoolNode>,
    used_ports: HashSet<u16>,
    deck: Option<RegionDeck>,
    burned_regions: HashMap<String, u64>,
    burned_subnets: HashMap<String, u64>,
    backoff: BackoffState,
    probe_model: String,
    model_warning: String,
    model_warning_at: u64,
    zero_round_passes: usize,
    consecutive_sweep_misses: u32,
    connect_fail_streak: u32,
    parked: usize,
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
            standby_target: DEFAULT_STANDBY_TARGET,
            active: None,
            standby: VecDeque::new(),
            nodes: HashMap::new(),
            used_ports: HashSet::new(),
            deck: None,
            burned_regions: HashMap::new(),
            burned_subnets: HashMap::new(),
            backoff: BackoffState::default(),
            probe_model: PREFERRED_PROBE_MODEL.to_owned(),
            model_warning: String::new(),
            model_warning_at: 0,
            zero_round_passes: 0,
            consecutive_sweep_misses: 0,
            connect_fail_streak: 0,
            parked: 0,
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

pub fn cfg_standby_target(settings: &Value) -> usize {
    settings
        .pointer("/surfsharkOpencodePool/standbyTarget")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_STANDBY_TARGET, |n| {
            (n as usize).clamp(MIN_STANDBY_TARGET, MAX_STANDBY_TARGET)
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

fn working_subnets_locked(rt: &PoolRuntime, exclude_region: Option<&str>) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut add = |id: &str| {
        if exclude_region == Some(id) {
            return;
        }
        if let Some(n) = rt.nodes.get(id)
            && let Some(sub) = subnet_24(&n.exit_ip)
        {
            set.insert(sub);
        }
    };
    if let Some(id) = rt.active.as_deref() {
        add(id);
    }
    for id in &rt.standby {
        add(id);
    }
    set
}

fn sort_standby_locked(rt: &mut PoolRuntime) {
    let mut ids: Vec<String> = rt.standby.drain(..).collect();
    ids.sort_by(|a, b| {
        let na = rt.nodes.get(a);
        let nb = rt.nodes.get(b);
        let la = na.map_or(u64::MAX, |n| if n.latency_ms == 0 { u64::MAX } else { n.latency_ms });
        let lb = nb.map_or(u64::MAX, |n| if n.latency_ms == 0 { u64::MAX } else { n.latency_ms });
        la.cmp(&lb)
            .then_with(|| nb.map_or(0, |n| n.verified_at).cmp(&na.map_or(0, |n| n.verified_at)))
            .then_with(|| a.cmp(b))
    });
    rt.standby = ids.into_iter().collect();
}

fn promote_next_active_locked(rt: &mut PoolRuntime) {
    if rt.active.is_some() {
        return;
    }
    sort_standby_locked(rt);
    while let Some(next_id) = rt.standby.pop_front() {
        if let Some(node) = rt.nodes.get_mut(&next_id)
            && node.port > 0
        {
            node.role = NodeRole::Active;
            node.note = "In use for OpenCode Free".to_owned();
            node.updated_at = now_ms();
            rt.last_action = format!("Promoted {next_id} ({} ms) to active exit", node.latency_ms);
            rt.active = Some(next_id);
            return;
        }
    }
}

fn mark_subnet_burned_locked(rt: &mut PoolRuntime, ip: &str, now: u64) {
    if let Some(sub) = subnet_24(ip) {
        rt.burned_subnets.insert(sub, now.saturating_add(SUBNET_COOLDOWN_MS));
    }
}

fn demote_to_recycling_locked(rt: &mut PoolRuntime, region: &str, note: &str) -> Option<String> {
    let was_active = rt.active.as_deref() == Some(region);
    if was_active {
        rt.active = None;
    }
    rt.standby.retain(|id| id != region);
    let now = now_ms();
    let mut freed_port = 0u16;
    let ip = if let Some(node) = rt.nodes.get_mut(region) {
        let live_tunnel = node.port > 0 && node.child.is_some();
        let exit_ip = node.exit_ip.clone();
        node.role = NodeRole::Recycling;
        node.failures = 0;
        if live_tunnel && (was_active || node.in_flight > 0) {
            node.drain_until = now.saturating_add(ACTIVE_DRAIN_GRACE_MS);
        } else {
            node.drain_until = 0;
            freed_port = node.port;
            node.kill_and_clean();
        }
        node.note = note.to_owned();
        node.updated_at = now;
        Some(exit_ip)
    } else {
        None
    };
    if freed_port > 0 {
        rt.used_ports.remove(&freed_port);
    }
    if was_active {
        rt.rotations = rt.rotations.saturating_add(1);
        promote_next_active_locked(rt);
    }
    ip
}

fn insert_working_locked(rt: &mut PoolRuntime, region: &str, latency_ms: u64, recovered: bool) {
    let now = now_ms();
    rt.standby.retain(|id| id != region);
    let take_active = rt.active.is_none() || rt.active.as_deref() == Some(region);
    let mut inserted = false;
    if let Some(node) = rt.nodes.get_mut(region) {
        node.latency_ms = latency_ms;
        node.verified_at = now;
        node.drain_until = 0;
        node.subnet = subnet_24(&node.exit_ip).unwrap_or_default();
        node.reconnect_attempts = 0;
        node.same_ip_count = 0;
        node.failures = 0;
        node.updated_at = now;
        if take_active {
            node.role = NodeRole::Active;
            node.note = "In use for OpenCode Free".to_owned();
            rt.active = Some(region.to_owned());
        } else {
            node.role = NodeRole::Standby;
            node.note = "Verified · waiting in pool".to_owned();
            rt.standby.push_back(region.to_owned());
        }
        inserted = true;
    }
    if inserted {
        rt.backoff.reset();
        rt.zero_round_passes = rt.zero_round_passes.saturating_add(1);
        rt.consecutive_sweep_misses = 0;
        rt.connect_fail_streak = 0;
        if !take_active {
            sort_standby_locked(rt);
        }
        if recovered {
            rt.recovered = rt.recovered.saturating_add(1);
            rt.last_action = format!("Recovered {region} ({latency_ms} ms) into pool");
        }
    }
}

pub fn record_ok(region: &str) {
    let now = now_ms();
    if let Ok(mut rt) = runtime().lock()
        && let Some(node) = rt.nodes.get_mut(region)
    {
        node.failures = 0;
        node.verified_at = now;
        node.updated_at = now;
    }
}

pub fn record_spent(state_dir: &Path, region: &str, ttl_ms: u64, now: u64) {
    let ip = runtime()
        .lock()
        .ok()
        .and_then(|mut rt| {
            let ip = demote_to_recycling_locked(
                &mut rt,
                region,
                "Used up on OpenCode · queued for swap",
            );
            if let Some(ref addr) = ip {
                mark_subnet_burned_locked(&mut rt, addr, now);
            }
            if let Some(node) = rt.nodes.get_mut(region) {
                node.reconnect_attempts = 1;
            }
            ip
        })
        .unwrap_or_default();
    if !ip.is_empty() {
        mark_spent(state_dir, ROUTE_ID, &ip, ttl_ms, now);
    }
    wake_notify().notify_one();
}

pub fn record_failed(region: &str) {
    let mut demoted = false;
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
            demoted = true;
        }
    }
    if demoted {
        wake_notify().notify_one();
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
    drop(rt);
    wake_notify().notify_one();
    Ok(())
}

pub fn retry_now() -> Result<(), String> {
    let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
    if !rt.running {
        return Err("OpenCode Auto-Pool is not running.".to_owned());
    }
    rt.backoff.until_ms = 0;
    rt.backoff.step = 0;
    rt.last_action = "Manual retry requested".to_owned();
    drop(rt);
    wake_notify().notify_one();
    Ok(())
}

pub fn header_summary() -> Option<Value> {
    let rt = runtime().lock().ok()?;
    if !rt.running {
        return None;
    }
    let backoff_sec = rt.backoff.remaining_ms(now_ms()).div_ceil(1000);
    Some(json!({
        "running": true,
        "phase": rt.phase.as_str(),
        "active": usize::from(rt.active.is_some()),
        "standby": rt.standby.len(),
        "size": rt.size,
        "standbyTarget": rt.standby_target,
        "backoffSec": backoff_sec,
    }))
}

pub fn unavailable_reason() -> String {
    let Ok(rt) = runtime().lock() else {
        return "Surfshark OpenCode Auto-Pool is unavailable.".to_owned();
    };
    let now = now_ms();
    match rt.phase {
        PoolPhase::Idle => "Surfshark OpenCode Auto-Pool is stopped.".to_owned(),
        PoolPhase::Connecting => {
            "Surfshark OpenCode Auto-Pool is connecting random locations.".to_owned()
        }
        PoolPhase::Probing => {
            "Surfshark OpenCode Auto-Pool is testing locations on OpenCode Free.".to_owned()
        }
        PoolPhase::Backoff => {
            let secs = rt.backoff.remaining_ms(now).div_ceil(1000);
            let reason = if rt.backoff.reason.is_empty() {
                "waiting before retrying"
            } else {
                rt.backoff.reason.as_str()
            };
            format!("Surfshark Auto-Pool is paused in backoff ({reason}; retrying in {secs}s).")
        }
        PoolPhase::Sweeping => {
            let tried = rt.deck.as_ref().map_or(0, RegionDeck::tried_count);
            let total = rt.deck.as_ref().map_or(0, RegionDeck::total_catalog);
            format!(
                "Surfshark Auto-Pool is sweeping locations for a working OpenCode exit ({tried}/{total} tried)."
            )
        }
        PoolPhase::Running | PoolPhase::StandbyFull => {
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
    let now = now_ms();
    match rt.phase {
        PoolPhase::Idle => "Auto-Pool stopped".to_owned(),
        PoolPhase::Connecting => format!("Auto-Pool · connecting {} locations", rt.size),
        PoolPhase::Probing => format!("Auto-Pool · testing {} locations", rt.nodes.len()),
        PoolPhase::StandbyFull => {
            let act = rt.active.as_deref().unwrap_or("none");
            format!(
                "Auto-Pool · active {act} · {} waiting (idle)",
                rt.standby.len()
            )
        }
        PoolPhase::Sweeping => {
            let tried = rt.deck.as_ref().map_or(0, RegionDeck::tried_count);
            let total = rt.deck.as_ref().map_or(0, RegionDeck::total_catalog);
            format!("Auto-Pool · sweeping {tried}/{total} locations")
        }
        PoolPhase::Backoff => {
            let secs = rt.backoff.remaining_ms(now).div_ceil(1000);
            format!("Auto-Pool · backoff (retry in {secs}s)")
        }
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
    rt.deck = None;
    rt.burned_regions.clear();
    rt.burned_subnets.clear();
    rt.backoff.reset();
    rt.model_warning.clear();
    rt.model_warning_at = 0;
    rt.zero_round_passes = 0;
    rt.consecutive_sweep_misses = 0;
    rt.connect_fail_streak = 0;
    rt.parked = 0;
    rt.last_action = "Stopped Auto-Pool".to_owned();
    drop(rt);
    wake_notify().notify_one();
}

pub fn status(settings: &Value) -> Value {
    let installed = find_wireproxy().is_some();
    let has_keys = settings
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let enabled = cfg_enabled(settings);
    let cfg_sz = cfg_size(settings);
    let cfg_target = cfg_standby_target(settings);
    let Ok(rt) = runtime().lock() else {
        return json!({
            "enabled": enabled,
            "size": cfg_sz,
            "standbyTarget": cfg_target,
            "running": false,
            "phase": "idle",
        });
    };
    let now = now_ms();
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
    let deck_json = rt.deck.as_ref().map_or_else(
        || json!({ "total": 0, "tried": 0, "round": 1, "remaining": 0 }),
        |d| {
            json!({
                "total": d.total_catalog(),
                "tried": d.tried_count(),
                "round": d.round(),
                "remaining": d.remaining(),
            })
        },
    );
    let burned_subnets = rt.burned_subnets.values().filter(|&&u| u > now).count();
    json!({
        "enabled": enabled,
        "installed": installed,
        "keysSaved": has_keys,
        "surfsharkEnabled": settings.pointer("/surfshark/enabled").and_then(Value::as_bool).unwrap_or(true),
        "routeInUse": route_in_use,
        "size": if rt.running { rt.size } else { cfg_sz },
        "standbyTarget": if rt.running { rt.standby_target } else { cfg_target },
        "running": rt.running,
        "phase": rt.phase.as_str(),
        "probeModel": rt.probe_model,
        "modelWarning": rt.model_warning,
        "backoffUntil": if rt.backoff.is_active(now) { rt.backoff.until_ms } else { 0 },
        "backoffReason": if rt.backoff.is_active(now) { rt.backoff.reason.as_str() } else { "" },
        "deck": deck_json,
        "burnedSubnets": burned_subnets,
        "parked": rt.parked,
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
            let want_target = v
                .get("standbyTarget")
                .and_then(Value::as_u64)
                .map_or_else(
                    || cfg_standby_target(&current),
                    |n| (n as usize).clamp(MIN_STANDBY_TARGET, MAX_STANDBY_TARGET),
                );
            let _ = crate::storage::update_settings(dir, |s| {
                if let Some(root) = s.as_object_mut() {
                    root.insert(
                        "surfsharkOpencodePool".into(),
                        json!({
                            "enabled": want_enabled,
                            "size": want_size,
                            "standbyTarget": want_target,
                        }),
                    );
                }
                Ok::<_, ()>(())
            });
            if want_enabled {
                let was_running = is_active();
                if was_running {
                    // Zero-disruption live update without tearing down the active exit.
                    if let Ok(mut rt) = runtime().lock() {
                        rt.size = want_size;
                        rt.standby_target = want_target;
                        rt.last_action = format!(
                            "Updated pool targets live (wave {want_size}, bench {want_target})"
                        );
                    }
                    wake_notify().notify_one();
                } else if let Err(err) = start_background(state.clone()) {
                    let _ = crate::storage::update_settings(dir, |s| {
                        if let Some(root) = s.as_object_mut() {
                            root.insert(
                                "surfsharkOpencodePool".into(),
                                json!({
                                    "enabled": false,
                                    "size": want_size,
                                    "standbyTarget": want_target,
                                }),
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
        (&Method::POST, "/admin/surfshark/opencode-pool/rescan") => {
            if let Err(err) = start_background(state.clone()) {
                return Some(super::direct::json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "ok": false, "error": err }),
                ));
            }
            let fresh = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(&fresh)))
        }
        (&Method::POST, "/admin/surfshark/opencode-pool/retry") => {
            if let Err(err) = retry_now() {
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
#[path = "surfshark_opencode_pool_tests.rs"]
mod tests;
