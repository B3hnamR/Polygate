//! Standalone Multi-IP Tor OpenCode Auto-Pool module.
//! Strictly isolated from the locked OpenCode Free bridge.
//!
//! Uses a single Tor Expert Bundle daemon (`native_tor`) and opens parallel
//! `IsolateSOCKSAuth` circuits (`socks5h://pgpool<seq>:x@127.0.0.1:<port>`):
//! - Deduplicates connected circuits by IPv4 `/24` subnet
//! - Probes unique `/24` circuits on OpenCode Free (dynamic model, preferring `deepseek-v4.1-flash-free`)
//! - Keeps 1 sticky lowest-latency `active` circuit and a latency-sorted `standby` bench
//! - Retains 60s `drain_until` grace on demoted live `active` circuits so concurrent streams finish cleanly
//! - Pushes burned exit IPs to Tor via `SETCONF ExcludeExitNodes`
//! - Backs off cleanly only on all-transient outages or after exhausting `MAX_ZERO_SWEEP_CIRCUITS` unique `/24`s
#![allow(dead_code)]
#[path = "tor_opencode_pool_worker.rs"]
mod worker;
#[cfg(test)]
#[path = "tor_opencode_pool_tests.rs"]
mod tests;

use super::native_server::StandaloneState;
use super::native_tor;
use super::native_vpn_common::{ExitScope, now_ms};
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use tokio::sync::Notify;

const DEFAULT_POOL_SIZE: usize = 12;
const MIN_POOL_SIZE: usize = 4;
const MAX_POOL_SIZE: usize = 24;
const DEFAULT_STANDBY_TARGET: usize = 6;
const MIN_STANDBY_TARGET: usize = 2;
const MAX_STANDBY_TARGET: usize = 12;
const SUBNET_COOLDOWN_MS: u64 = 30 * 60_000;
const STANDBY_STALE_MS: u64 = 30 * 60_000;
const ACTIVE_DRAIN_GRACE_MS: u64 = 60_000;
const MODEL_RECHECK_MS: u64 = 2 * 60_000;
const MAX_ZERO_SWEEP_CIRCUITS: usize = 48;
const PREFERRED_PROBE_MODEL: &str = "deepseek-v4.1-flash-free";
const BACKOFF_STEPS_MS: &[u64] = &[30_000, 120_000, 300_000, 600_000];

pub(super) fn wake_notify() -> &'static Notify {
    static WAKE: OnceLock<Notify> = OnceLock::new();
    WAKE.get_or_init(Notify::new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TorPoolPhase {
    Idle,
    Booting,
    Probing,
    Running,
    StandbyFull,
    Sweeping,
    Backoff,
}

impl TorPoolPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Booting => "booting",
            Self::Probing => "probing",
            Self::Running => "running",
            Self::StandbyFull => "standby_full",
            Self::Sweeping => "sweeping",
            Self::Backoff => "backoff",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TorNodeRole {
    Connecting,
    Testing,
    Active,
    Standby,
    Recycling,
}

impl TorNodeRole {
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
pub(super) enum TorProbeOutcome {
    Ok { latency_ms: u64 },
    IpLimit { note: String },
    ModelNotFound { note: String },
    Transient { status: u16, note: String },
}

#[derive(Debug, Clone)]
struct TorCircuitNode {
    id: String,
    circuit_seq: u64,
    socks_port: u16,
    exit_ip: String,
    subnet: String,
    loc: String,
    colo: String,
    role: TorNodeRole,
    latency_ms: u64,
    verified_at: u64,
    drain_until: u64,
    failures: u32,
    note: String,
    updated_at: u64,
}

impl TorCircuitNode {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "circuitSeq": self.circuit_seq,
            "exitIp": self.exit_ip,
            "subnet": if self.subnet.is_empty() { String::new() } else { format!("{}.0/24", self.subnet) },
            "loc": self.loc,
            "colo": self.colo,
            "role": self.role.as_str(),
            "latencyMs": self.latency_ms,
            "verifiedAt": self.verified_at,
            "note": self.note,
            "updatedAt": self.updated_at,
        })
    }
}

/// One chosen Tor circuit pick inside the Multi-IP Tor Auto-Pool.
#[derive(Debug, Clone)]
pub struct TorExitPick {
    pub slot_id: String,
    pub socks_url: String,
    pub exit_ip: String,
}

#[derive(Debug, Clone, Default)]
struct BackoffState {
    step: usize,
    until_ms: u64,
    reason: String,
}

impl BackoffState {
    fn trigger(&mut self, reason: String, now: u64) -> u64 {
        let delay = BACKOFF_STEPS_MS[self.step.min(BACKOFF_STEPS_MS.len() - 1)];
        self.until_ms = now.saturating_add(delay);
        self.step = (self.step + 1).min(BACKOFF_STEPS_MS.len() - 1);
        self.reason = reason;
        delay
    }

    fn reset(&mut self) {
        self.step = 0;
        self.until_ms = 0;
        self.reason.clear();
    }

    fn is_active(&self, now: u64) -> bool {
        self.until_ms > now
    }

    fn remaining_ms(&self, now: u64) -> u64 {
        self.until_ms.saturating_sub(now)
    }
}

struct TorPoolRuntime {
    epoch: u64,
    running: bool,
    phase: TorPoolPhase,
    size: usize,
    standby_target: usize,
    next_seq: u64,
    socks_port: u16,
    active: Option<String>,
    standby: VecDeque<String>,
    nodes: HashMap<String, TorCircuitNode>,
    burned_ips: HashSet<String>,
    burned_subnets: HashMap<String, u64>,
    tried_circuits: usize,
    zero_sweep_tested: usize,
    backoff: BackoffState,
    probe_model: String,
    model_warning: String,
    model_warning_at: u64,
    rotations: u64,
    recovered: u64,
    last_action: String,
    last_error: String,
}

impl Default for TorPoolRuntime {
    fn default() -> Self {
        Self {
            epoch: 0,
            running: false,
            phase: TorPoolPhase::Idle,
            size: DEFAULT_POOL_SIZE,
            standby_target: DEFAULT_STANDBY_TARGET,
            next_seq: 1,
            socks_port: native_tor::DEFAULT_SOCKS_PORT,
            active: None,
            standby: VecDeque::new(),
            nodes: HashMap::new(),
            burned_ips: HashSet::new(),
            burned_subnets: HashMap::new(),
            tried_circuits: 0,
            zero_sweep_tested: 0,
            backoff: BackoffState::default(),
            probe_model: PREFERRED_PROBE_MODEL.to_owned(),
            model_warning: String::new(),
            model_warning_at: 0,
            rotations: 0,
            recovered: 0,
            last_action: String::new(),
            last_error: String::new(),
        }
    }
}

fn runtime() -> &'static Mutex<TorPoolRuntime> {
    static RT: OnceLock<Mutex<TorPoolRuntime>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(TorPoolRuntime::default()))
}

pub(super) fn subnet_24(ip: &str) -> Option<String> {
    let addr: Ipv4Addr = ip.trim().parse().ok()?;
    let [a, b, c, _] = addr.octets();
    Some(format!("{a}.{b}.{c}"))
}

pub(super) fn should_backoff_on_initial_zero(outcomes: &[TorProbeOutcome]) -> bool {
    outcomes.len() >= 4
        && outcomes
            .iter()
            .all(|o| matches!(o, TorProbeOutcome::Transient { .. }))
}

pub(super) fn summarize_failures<'a, I: IntoIterator<Item = &'a TorProbeOutcome>>(
    outcomes: I,
) -> String {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for outcome in outcomes {
        let label = match outcome {
            TorProbeOutcome::Ok { .. } => continue,
            TorProbeOutcome::IpLimit { .. } => "429 limit".to_owned(),
            TorProbeOutcome::ModelNotFound { .. } => "model unavailable".to_owned(),
            TorProbeOutcome::Transient { status, note } => {
                if *status == 0 || *status == 200 {
                    let t = note.trim();
                    if t.is_empty() { format!("HTTP {status}") } else { t.to_owned() }
                } else {
                    format!("HTTP {status}")
                }
            }
        };
        *counts.entry(label).or_insert(0) += 1;
    }
    if counts.is_empty() {
        return String::new();
    }
    let mut buckets: Vec<(usize, String)> = counts.into_iter().map(|(l, n)| (n, l)).collect();
    buckets.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    buckets
        .into_iter()
        .take(3)
        .map(|(n, l)| format!("{n}× {l}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn pick_probe_model(active_free_models: &[String], avoid: &[String]) -> String {
    let is_avoided = |id: &str| avoid.iter().any(|a| a.eq_ignore_ascii_case(id));
    if active_free_models
        .iter()
        .any(|m| m.eq_ignore_ascii_case(PREFERRED_PROBE_MODEL))
        && !is_avoided(PREFERRED_PROBE_MODEL)
    {
        return PREFERRED_PROBE_MODEL.to_owned();
    }
    if let Some(found) = active_free_models.iter().find(|m| !is_avoided(m)) {
        return found.clone();
    }
    if !is_avoided(PREFERRED_PROBE_MODEL) {
        return PREFERRED_PROBE_MODEL.to_owned();
    }
    active_free_models
        .first()
        .cloned()
        .unwrap_or_else(|| PREFERRED_PROBE_MODEL.to_owned())
}

pub(super) fn pick_alternate_model(active_free_models: &[String], primary: &str) -> Option<String> {
    active_free_models
        .iter()
        .find(|m| !m.eq_ignore_ascii_case(primary))
        .cloned()
}

pub fn cfg_enabled(settings: &Value) -> bool {
    settings
        .pointer("/torOpencodePool/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn cfg_size(settings: &Value) -> usize {
    settings
        .pointer("/torOpencodePool/size")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_POOL_SIZE, |n| {
            (n as usize).clamp(MIN_POOL_SIZE, MAX_POOL_SIZE)
        })
}

pub fn cfg_standby_target(settings: &Value) -> usize {
    settings
        .pointer("/torOpencodePool/standbyTarget")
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
            .filter(|n| n.socks_port > 0 && !n.exit_ip.is_empty())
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
            .is_some_and(|id| rt.nodes.get(id).is_some_and(|n| n.socks_port > 0));
        let wait = rt
            .standby
            .iter()
            .filter(|id| rt.nodes.get(*id).is_some_and(|n| n.socks_port > 0))
            .count();
        usize::from(act) + wait
    } else {
        rt.nodes
            .values()
            .filter(|n| n.socks_port > 0 && !n.exit_ip.is_empty())
            .count()
    }
}

pub fn pick_exit(tried: &HashSet<String>, scope: ExitScope) -> Option<TorExitPick> {
    let rt = runtime().lock().ok()?;
    if !rt.running {
        return None;
    }
    let to_pick = |n: &TorCircuitNode| TorExitPick {
        slot_id: n.id.clone(),
        socks_url: native_tor::build_pool_socks_url(n.socks_port, n.circuit_seq),
        exit_ip: n.exit_ip.clone(),
    };
    if let Some(id) = rt.active.as_deref()
        && !tried.contains(id)
        && let Some(n) = rt.nodes.get(id)
        && n.socks_port > 0
    {
        return Some(to_pick(n));
    }
    for id in &rt.standby {
        if !tried.contains(id)
            && let Some(n) = rt.nodes.get(id)
            && n.socks_port > 0
        {
            return Some(to_pick(n));
        }
    }
    if scope != ExitScope::OpenCode {
        for n in rt.nodes.values() {
            if n.socks_port > 0 && !n.exit_ip.is_empty() && !tried.contains(&n.id) {
                return Some(to_pick(n));
            }
        }
    }
    None
}

fn working_subnets_locked(rt: &TorPoolRuntime, exclude_id: Option<&str>) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut add = |id: &str| {
        if exclude_id == Some(id) {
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

fn sort_standby_locked(rt: &mut TorPoolRuntime) {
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

fn promote_next_active_locked(rt: &mut TorPoolRuntime) {
    if rt.active.is_some() {
        return;
    }
    sort_standby_locked(rt);
    while let Some(next_id) = rt.standby.pop_front() {
        if let Some(node) = rt.nodes.get_mut(&next_id)
            && node.socks_port > 0
        {
            node.role = TorNodeRole::Active;
            node.note = "In use for OpenCode Free".to_owned();
            node.updated_at = now_ms();
            rt.last_action = format!("Promoted {next_id} ({} ms) to active circuit", node.latency_ms);
            rt.active = Some(next_id);
            return;
        }
    }
}

fn mark_burned_locked(rt: &mut TorPoolRuntime, ip: &str, now: u64) {
    let trimmed = ip.trim();
    if !trimmed.is_empty() {
        rt.burned_ips.insert(trimmed.to_owned());
        if let Some(sub) = subnet_24(trimmed) {
            rt.burned_subnets
                .insert(sub, now.saturating_add(SUBNET_COOLDOWN_MS));
        }
    }
}

fn demote_to_recycling_locked(rt: &mut TorPoolRuntime, slot_id: &str, note: &str) -> Option<String> {
    let was_active = rt.active.as_deref() == Some(slot_id);
    if was_active {
        rt.active = None;
    }
    rt.standby.retain(|id| id != slot_id);
    let now = now_ms();
    let ip = if let Some(node) = rt.nodes.get_mut(slot_id) {
        let live_circuit = node.socks_port > 0 && !node.exit_ip.is_empty();
        let exit_ip = node.exit_ip.clone();
        node.role = TorNodeRole::Recycling;
        node.failures = 0;
        node.note = note.to_owned();
        node.updated_at = now;
        if was_active && live_circuit {
            node.drain_until = now.saturating_add(ACTIVE_DRAIN_GRACE_MS);
        } else {
            node.drain_until = 0;
            node.socks_port = 0;
        }
        Some(exit_ip)
    } else {
        None
    };
    if was_active {
        rt.rotations = rt.rotations.saturating_add(1);
        promote_next_active_locked(rt);
    }
    ip
}

fn insert_working_locked(rt: &mut TorPoolRuntime, slot_id: &str, latency_ms: u64, recovered: bool) {
    let now = now_ms();
    rt.standby.retain(|id| id != slot_id);
    let take_active = rt.active.is_none() || rt.active.as_deref() == Some(slot_id);
    let mut inserted = false;
    if let Some(node) = rt.nodes.get_mut(slot_id) {
        node.latency_ms = latency_ms;
        node.verified_at = now;
        node.drain_until = 0;
        node.subnet = subnet_24(&node.exit_ip).unwrap_or_default();
        node.failures = 0;
        node.updated_at = now;
        if take_active {
            node.role = TorNodeRole::Active;
            node.note = "In use for OpenCode Free".to_owned();
            rt.active = Some(slot_id.to_owned());
        } else {
            node.role = TorNodeRole::Standby;
            node.note = "Verified · waiting in pool".to_owned();
            rt.standby.push_back(slot_id.to_owned());
        }
        inserted = true;
    }
    if inserted {
        rt.backoff.reset();
        rt.zero_sweep_tested = 0;
        if !take_active {
            sort_standby_locked(rt);
        }
        if recovered {
            rt.recovered = rt.recovered.saturating_add(1);
            rt.last_action = format!("Recovered Tor circuit {slot_id} ({latency_ms} ms)");
        }
    }
}

pub fn record_ok(slot_id: &str) {
    let now = now_ms();
    if let Ok(mut rt) = runtime().lock()
        && let Some(node) = rt.nodes.get_mut(slot_id)
    {
        node.failures = 0;
        node.verified_at = now;
        node.updated_at = now;
    }
}

pub fn record_spent(state_dir: &Path, slot_id: &str, now: u64) {
    let ip = runtime()
        .lock()
        .ok()
        .and_then(|mut rt| {
            let ip = demote_to_recycling_locked(&mut rt, slot_id, "Used up on OpenCode · excluded");
            if let Some(ref addr) = ip {
                mark_burned_locked(&mut rt, addr, now);
            }
            ip
        })
        .unwrap_or_default();
    if !ip.is_empty() {
        let dir = state_dir.to_path_buf();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = native_tor::exclude_burned_ips(&dir, &[ip]).await;
            });
        }
    }
    wake_notify().notify_one();
}

pub fn record_failed(slot_id: &str) {
    let mut demoted = false;
    if let Ok(mut rt) = runtime().lock() {
        let should_demote = if let Some(node) = rt.nodes.get_mut(slot_id) {
            node.failures = node.failures.saturating_add(1);
            node.failures >= 2
        } else {
            false
        };
        if should_demote {
            let _ = demote_to_recycling_locked(&mut rt, slot_id, "Repeated failures · replacing");
            demoted = true;
        }
    }
    if demoted {
        wake_notify().notify_one();
    }
}

/// Soft-rotate an active circuit that passed the small probe but cleanly refused a
/// large request. Keeps the circuit alive (no burn/exclude) and moves it to the bench back.
pub fn record_clean_refusal(slot_id: &str) {
    if let Ok(mut rt) = runtime().lock() {
        if !rt.running {
            return;
        }
        if rt.active.as_deref() != Some(slot_id) {
            if let Some(pos) = rt.standby.iter().position(|id| id == slot_id) {
                rt.standby.remove(pos);
                rt.standby.push_back(slot_id.to_owned());
                if let Some(node) = rt.nodes.get_mut(slot_id) {
                    node.note = "Large request refused · moved back in bench".to_owned();
                    node.updated_at = now_ms();
                }
            }
            return;
        }
        if rt.standby.is_empty() {
            if let Some(node) = rt.nodes.get_mut(slot_id) {
                node.note = "Large request refused · no standby to swap".to_owned();
                node.updated_at = now_ms();
            }
            return;
        }
        let old = slot_id.to_owned();
        rt.active = None;
        rt.standby.retain(|id| id != &old);
        if let Some(node) = rt.nodes.get_mut(&old) {
            node.role = TorNodeRole::Standby;
            node.note = "Large request refused · moved back in bench".to_owned();
            node.updated_at = now_ms();
        }
        promote_next_active_locked(&mut rt);
        if rt.active.is_none() {
            if let Some(node) = rt.nodes.get_mut(&old) {
                node.role = TorNodeRole::Active;
            }
            rt.active = Some(old);
            return;
        }
        rt.standby.push_back(old.clone());
        rt.rotations = rt.rotations.saturating_add(1);
        rt.last_action = format!("Rotated away from {old} after clean refusal");
    }
}

/// Immediately replace the circuit that cut a streaming response instead of waiting for
/// two separate failures.
pub fn record_stream_failure(slot_id: &str) {
    let mut demoted = false;
    if let Ok(mut rt) = runtime().lock()
        && rt.running
        && let Some(node) = rt.nodes.get_mut(slot_id)
    {
        node.failures = node.failures.saturating_add(1);
        let _ = demote_to_recycling_locked(&mut rt, slot_id, "Stream failed · replacing");
        demoted = true;
    }
    if demoted {
        wake_notify().notify_one();
    }
}

pub fn rotate_active_now() -> Result<(), String> {
    let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
    if !rt.running {
        return Err("Tor Multi-IP pool is not running.".to_owned());
    }
    if rt.standby.is_empty() {
        return Err("No other working Tor circuit is waiting right now.".to_owned());
    }
    if let Some(cur) = rt.active.clone() {
        let _ = demote_to_recycling_locked(&mut rt, &cur, "Rotated manually · queued for replacement");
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
        return Err("Tor Multi-IP pool is not running.".to_owned());
    }
    rt.backoff.until_ms = 0;
    rt.backoff.step = 0;
    rt.zero_sweep_tested = 0;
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
    Some(json!({
        "running": true,
        "phase": rt.phase.as_str(),
        "active": usize::from(rt.active.is_some()),
        "standby": rt.standby.len(),
        "size": rt.size,
        "standbyTarget": rt.standby_target,
        "backoffSec": rt.backoff.remaining_ms(now_ms()).div_ceil(1000),
    }))
}

pub fn route_detail() -> String {
    let Ok(rt) = runtime().lock() else {
        return "Multi-IP Tor pool".to_owned();
    };
    match rt.phase {
        TorPoolPhase::Backoff => format!(
            "Tor pool · backoff ({}s)",
            rt.backoff.remaining_ms(now_ms()).div_ceil(1000)
        ),
        TorPoolPhase::Sweeping => format!(
            "Tor pool · sweeping ({} tried, {} excluded)",
            rt.tried_circuits,
            rt.burned_ips.len()
        ),
        TorPoolPhase::StandbyFull => format!(
            "Tor pool · active {} · {} waiting",
            rt.active.as_deref().unwrap_or("none"),
            rt.standby.len()
        ),
        _ => format!(
            "Tor pool · active {} · {} waiting",
            rt.active.as_deref().unwrap_or("none"),
            rt.standby.len()
        ),
    }
}

pub fn unavailable_reason() -> String {
    let Ok(rt) = runtime().lock() else {
        return "Tor Multi-IP pool is unavailable.".to_owned();
    };
    let now = now_ms();
    match rt.phase {
        TorPoolPhase::Idle => "Tor Multi-IP pool is stopped.".to_owned(),
        TorPoolPhase::Booting => "Tor Multi-IP pool is starting Tor and opening circuits.".to_owned(),
        TorPoolPhase::Probing => "Tor Multi-IP pool is testing circuits on OpenCode Free.".to_owned(),
        TorPoolPhase::Backoff => {
            let secs = rt.backoff.remaining_ms(now).div_ceil(1000);
            let reason = if rt.backoff.reason.is_empty() {
                "waiting before retrying"
            } else {
                rt.backoff.reason.as_str()
            };
            format!("Tor Multi-IP pool is paused in backoff ({reason}; retrying in {secs}s).")
        }
        TorPoolPhase::Sweeping => format!(
            "Tor Multi-IP pool is sweeping fresh circuits ({} tried, {} excluded).",
            rt.tried_circuits,
            rt.burned_ips.len()
        ),
        _ => format!(
            "No verified Tor circuit is ready right now ({} excluded).",
            rt.burned_ips.len()
        ),
    }
}

pub fn stop_sync() {
    let Ok(mut rt) = runtime().lock() else {
        return;
    };
    rt.epoch = rt.epoch.wrapping_add(1);
    rt.running = false;
    rt.phase = TorPoolPhase::Idle;
    rt.active = None;
    rt.standby.clear();
    rt.nodes.clear();
    rt.burned_ips.clear();
    rt.burned_subnets.clear();
    rt.tried_circuits = 0;
    rt.zero_sweep_tested = 0;
    rt.backoff.reset();
    rt.model_warning.clear();
    rt.model_warning_at = 0;
    rt.last_action = "Stopped Tor Multi-IP pool".to_owned();
    drop(rt);
    wake_notify().notify_one();
}

pub fn maybe_auto_start(state: StandaloneState) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if cfg_enabled(&settings) {
        let _ = worker::start_background(state);
    }
}

pub fn status(state_dir: &Path, settings: &Value) -> Value {
    let installed = native_tor::find_tor(
        settings.pointer("/tor/helperPath").and_then(Value::as_str),
        state_dir,
    )
    .is_some();
    let enabled = cfg_enabled(settings);
    let cfg_sz = cfg_size(settings);
    let cfg_target = cfg_standby_target(settings);
    let Ok(rt) = runtime().lock() else {
        return json!({
            "enabled": enabled,
            "installed": installed,
            "size": cfg_sz,
            "standbyTarget": cfg_target,
            "running": false,
            "phase": "idle",
        });
    };
    let active = rt
        .active
        .as_deref()
        .and_then(|id| rt.nodes.get(id))
        .map(TorCircuitNode::to_json);
    let standby: Vec<Value> = rt
        .standby
        .iter()
        .filter_map(|id| rt.nodes.get(id).map(TorCircuitNode::to_json))
        .collect();
    let mut testing = Vec::new();
    let mut connecting = Vec::new();
    let mut recycling = Vec::new();
    for node in rt.nodes.values() {
        match node.role {
            TorNodeRole::Testing => testing.push(node.to_json()),
            TorNodeRole::Connecting => connecting.push(node.to_json()),
            TorNodeRole::Recycling => recycling.push(node.to_json()),
            TorNodeRole::Active | TorNodeRole::Standby => {}
        }
    }
    json!({
        "enabled": enabled,
        "installed": installed,
        "size": rt.size,
        "standbyTarget": rt.standby_target,
        "running": rt.running,
        "phase": rt.phase.as_str(),
        "probeModel": rt.probe_model,
        "modelWarning": rt.model_warning,
        "backoffUntil": rt.backoff.until_ms,
        "backoffReason": rt.backoff.reason,
        "triedCircuits": rt.tried_circuits,
        "burnedSubnets": rt.burned_subnets.len(),
        "excludedExits": rt.burned_ips.len(),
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

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    let dir = &state.backend.state_dir;
    match (method, path) {
        (&Method::GET, "/admin/tor/opencode-pool/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(dir, &s)))
        }
        (&Method::POST, "/admin/tor/opencode-pool/toggle") => {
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
                        "torOpencodePool".into(),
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
                if is_active() {
                    if let Ok(mut rt) = runtime().lock() {
                        rt.size = want_size;
                        rt.standby_target = want_target;
                        rt.last_action = format!(
                            "Updated Tor pool targets live (wave {want_size}, bench {want_target})"
                        );
                    }
                    wake_notify().notify_one();
                } else if let Err(err) = worker::start_background(state.clone()) {
                    let _ = crate::storage::update_settings(dir, |s| {
                        if let Some(root) = s.as_object_mut() {
                            root.insert(
                                "torOpencodePool".into(),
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
            Some(super::direct::json_response(StatusCode::OK, status(dir, &fresh)))
        }
        (&Method::POST, "/admin/tor/opencode-pool/rotate") => {
            if let Err(err) = rotate_active_now() {
                return Some(super::direct::json_response(
                    StatusCode::CONFLICT,
                    json!({ "ok": false, "error": err }),
                ));
            }
            let fresh = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(dir, &fresh)))
        }
        (&Method::POST, "/admin/tor/opencode-pool/rescan") => {
            if let Err(err) = worker::start_background(state.clone()) {
                return Some(super::direct::json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "ok": false, "error": err }),
                ));
            }
            let fresh = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(dir, &fresh)))
        }
        (&Method::POST, "/admin/tor/opencode-pool/retry") => {
            if let Err(err) = retry_now() {
                return Some(super::direct::json_response(
                    StatusCode::CONFLICT,
                    json!({ "ok": false, "error": err }),
                ));
            }
            let fresh = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(super::direct::json_response(StatusCode::OK, status(dir, &fresh)))
        }
        _ => None,
    }
}
