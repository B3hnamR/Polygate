//! Background engine for Psiphon OpenCode Auto-Pool:
//! startup hygiene, dynamic probe-model selection, Stage 1 uniform-failure diagnosis,
//! and handoff to `psiphon_opencode_pool_recycle.rs`.
#[path = "psiphon_opencode_pool_recycle.rs"]
mod recycle;
use super::deck::{
    ProbeOutcome, RegionDeck, country_name, pick_alternate_model, pick_probe_model,
    should_backoff_on_initial_zero, subnet_24, summarize_failures,
};
use super::{
    NodeRole, POOL_PORT_BASE, PoolNode, PoolPhase, RegionSpec, SPENT_TTL_MS, cfg_size,
    cfg_standby_target, demote_to_recycling_locked, insert_working_locked,
    mark_subnet_burned_locked, runtime, stop_sync,
};
use crate::gateway::compatible_exit::Exit;
use crate::gateway::native_psiphon::{
    PSIPHON_KNOWN, ROUTE_ID, build_merged_psiphon_config, cfg_enabled as psiphon_cfg_enabled,
    copy_dir_recursive, is_valid_region, save_available_regions, store_dir,
};
use crate::gateway::native_reply::{self, Observer};
use crate::gateway::native_routing::opencode_free_limit;
use crate::gateway::native_server::StandaloneState;
use crate::gateway::native_tool_guard::ToolGuard;
use crate::gateway::native_vpn_common::{
    bind_child_to_job, ensure_managed_route, find_psiphon_bundle, free_port, hide_window,
    mark_spent, now_ms, restrict_file_perms, trace_via_socks,
};
use futures_util::stream::{self, StreamExt};
use recycle::recycle_loop;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Notify;

pub(super) fn load_region_specs(settings: &Value) -> Vec<RegionSpec> {
    let mut set = BTreeSet::new();
    if let Some(arr) = settings.pointer("/psiphon/available").and_then(Value::as_array)
        && !arr.is_empty()
    {
        for v in arr.iter().filter_map(Value::as_str) {
            let up = v.trim().to_ascii_uppercase();
            if is_valid_region(&up) {
                set.insert(up);
            }
        }
    }
    if set.is_empty() {
        for r in PSIPHON_KNOWN {
            set.insert((*r).to_owned());
        }
    }
    set.into_iter()
        .map(|id| {
            let country = country_name(&id).to_owned();
            RegionSpec { id, country }
        })
        .collect()
}

pub(super) fn new_node(spec: RegionSpec, role: NodeRole, note: String) -> PoolNode {
    PoolNode {
        spec,
        port: 0,
        exit_ip: String::new(),
        location: String::new(),
        subnet: String::new(),
        role,
        latency_ms: 0,
        verified_at: 0,
        drain_until: 0,
        reconnect_attempts: 0,
        same_ip_count: 0,
        failures: 0,
        note,
        updated_at: now_ms(),
        work_dir: PathBuf::new(),
        child: None,
        stderr: None,
        leases: Default::default(),
    }
}

fn cleanup_stale_dirs(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

fn alloc_port(epoch: u64) -> Option<u16> {
    let mut rt = runtime().lock().ok()?;
    if rt.epoch != epoch {
        return None;
    }
    let port = free_port(POOL_PORT_BASE, &rt.used_ports).ok()?;
    rt.used_ports.insert(port);
    Some(port)
}

fn release_port(port: u16) {
    if port > 0
        && let Ok(mut rt) = runtime().lock()
    {
        rt.used_ports.remove(&port);
    }
}

pub(super) fn same_epoch(epoch: u64) -> bool {
    runtime()
        .lock()
        .ok()
        .is_some_and(|rt| rt.epoch == epoch && rt.running)
}

pub(super) fn park_recycling_locked(rt: &mut super::PoolRuntime) -> usize {
    let now = now_ms();
    let ids: Vec<String> = rt
        .nodes
        .values()
        .filter(|n| {
            n.role == NodeRole::Recycling
                && n.drain_until <= now
                && (n.leases.count() == 0
                    || now >= n.drain_until.saturating_add(super::INFLIGHT_HARD_CAP_MS))
        })
        .map(|n| n.spec.id.clone())
        .collect();
    let mut parked = 0usize;
    for id in ids {
        if let Some(mut node) = rt.nodes.remove(&id) {
            let port = node.port;
            node.kill_and_clean();
            if port > 0 {
                rt.used_ports.remove(&port);
            }
            parked += 1;
        }
    }
    parked
}

pub(super) fn park_all_nodes_locked(rt: &mut super::PoolRuntime) -> usize {
    let mut count = 0usize;
    for (_, mut node) in rt.nodes.drain() {
        node.kill_and_clean();
        count += 1;
    }
    rt.active = None;
    rt.standby.clear();
    rt.used_ports.clear();
    count
}

fn spawn_pool_notice_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    state_dir: PathBuf,
    connected: Arc<AtomicBool>,
    ready_notify: Arc<Notify>,
    last_stderr: super::StderrLog,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(notice) = serde_json::from_str::<Value>(&line) else {
                let msg = line.trim();
                if !msg.is_empty()
                    && let Ok(mut slot) = last_stderr.lock()
                {
                    let snippet: String = msg.chars().take(80).collect();
                    *slot = snippet;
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
                    if count > 0 {
                        connected.store(true, Ordering::Release);
                        ready_notify.notify_waiters();
                    }
                }
                "Error" | "Alert" => {
                    if let Some(msg) = data.get("message").and_then(Value::as_str)
                        && let Ok(mut slot) = last_stderr.lock()
                    {
                        let snippet: String = msg.chars().take(80).collect();
                        *slot = snippet;
                    }
                }
                _ => {}
            }
        }
    });
}

pub(super) async fn connect_spec(
    state_dir: &Path,
    core: &Path,
    bundle_dir: &Path,
    tmp_dir: &Path,
    spec: &RegionSpec,
    epoch: u64,
) -> Result<(u16, String, String, Child, PathBuf, super::StderrLog), String> {
    let port = alloc_port(epoch).ok_or_else(|| "no free port or stopped".to_owned())?;
    let slot_dir = tmp_dir.join(format!("{}-{}-{}", spec.id.to_ascii_lowercase(), port, now_ms()));
    if let Err(e) = std::fs::create_dir_all(&slot_dir) {
        release_port(port);
        return Err(format!("create slot dir: {e}"));
    }
    let nodes_store = store_dir(&state_dir.join("psiphon").join("nodes"));
    let dst_store = store_dir(&slot_dir);
    if nodes_store.is_dir() && !dst_store.exists() {
        copy_dir_recursive(&nodes_store, &dst_store);
    }
    let cfg = match build_merged_psiphon_config(bundle_dir, &slot_dir, port, Some(&spec.id)) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&slot_dir);
            release_port(port);
            return Err(e);
        }
    };
    let cfg_path = slot_dir.join("polygate.config");
    if let Err(e) = std::fs::write(&cfg_path, cfg.to_string()) {
        let _ = std::fs::remove_dir_all(&slot_dir);
        release_port(port);
        return Err(format!("write config: {e}"));
    }
    restrict_file_perms(&cfg_path);

    let mut cmd = Command::new(core);
    cmd.arg("-config")
        .arg(&cfg_path)
        .arg("-serverList")
        .arg(bundle_dir.join("server-list.dat"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    hide_window(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&slot_dir);
            release_port(port);
            return Err(format!("spawn psiphon-tunnel-core: {e}"));
        }
    };
    bind_child_to_job(&child);

    let connected = Arc::new(AtomicBool::new(false));
    let ready_notify = Arc::new(Notify::new());
    let last_stderr = Arc::new(Mutex::new(String::new()));
    if let Some(out) = child.stdout.take() {
        spawn_pool_notice_reader(
            out,
            state_dir.to_path_buf(),
            Arc::clone(&connected),
            Arc::clone(&ready_notify),
            Arc::clone(&last_stderr),
        );
    }
    if let Some(err) = child.stderr.take() {
        spawn_pool_notice_reader(
            err,
            state_dir.to_path_buf(),
            Arc::clone(&connected),
            Arc::clone(&ready_notify),
            Arc::clone(&last_stderr),
        );
    }

    let stderr_tail = |buf: &super::StderrLog| -> String {
        buf.lock()
            .ok()
            .map(|s| s.clone())
            .filter(|s| !s.is_empty())
            .map(|s| format!(": {s}"))
            .unwrap_or_default()
    };

    let deadline = Instant::now() + Duration::from_secs(35);
    while !connected.load(Ordering::Acquire) && Instant::now() < deadline {
        if runtime().lock().ok().is_none_or(|rt| rt.epoch != epoch) {
            let _ = child.start_kill();
            let _ = std::fs::remove_dir_all(&slot_dir);
            release_port(port);
            return Err("stopped".to_owned());
        }
        if let Ok(Some(st)) = child.try_wait() {
            let _ = std::fs::remove_dir_all(&slot_dir);
            release_port(port);
            return Err(format!("psiphon exited ({st}){}", stderr_tail(&last_stderr)));
        }
        tokio::select! {
            _ = ready_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }

    if !connected.load(Ordering::Acquire) {
        let _ = child.start_kill();
        let _ = std::fs::remove_dir_all(&slot_dir);
        release_port(port);
        return Err(format!("handshake timeout{}", stderr_tail(&last_stderr)));
    }

    for attempt in 0..2 {
        if runtime().lock().ok().is_none_or(|rt| rt.epoch != epoch) {
            let _ = child.start_kill();
            let _ = std::fs::remove_dir_all(&slot_dir);
            release_port(port);
            return Err("stopped".to_owned());
        }
        if let Some(info) = trace_via_socks(port, 8_000).await {
            return Ok((port, info.ip, info.loc, child, slot_dir, last_stderr));
        }
        if attempt == 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    let _ = child.start_kill();
    let _ = std::fs::remove_dir_all(&slot_dir);
    release_port(port);
    Err(format!("trace failed{}", stderr_tail(&last_stderr)))
}

fn is_model_not_found(status: u16, body_text: &str) -> bool {
    if matches!(status, 404 | 410) {
        return true;
    }
    let low = body_text.to_ascii_lowercase();
    low.contains("model")
        && (low.contains("not found")
            || low.contains("does not exist")
            || low.contains("deprecated")
            || low.contains("unknown"))
}

pub(super) async fn probe_opencode(state: &StandaloneState, port: u16, model: &str) -> ProbeOutcome {
    use std::sync::atomic::AtomicU64;
    static PROBE_SEQ: AtomicU64 = AtomicU64::new(1);
    let started = Instant::now();
    let body = json!({
        "model": model,
        "messages": [{ "role": "user", "content": "Reply with just OK" }],
        "max_tokens": 64
    });
    let exit = Exit::Proxy {
        url: format!("socks5h://127.0.0.1:{port}"),
    };
    let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut headers = BTreeMap::new();
    headers.insert(
        "x-session-id".to_owned(),
        format!("psi-pool-{}-{port}-{seq}", now_ms()),
    );
    let send = state
        .providers
        .opencode
        .send_chat(exit, "cli", "polygate", headers, body, now_ms());
    let (resp, prep, _) = match tokio::time::timeout(Duration::from_secs(25), send).await {
        Ok(Ok(t)) => t,
        Ok(Err(code)) => {
            return ProbeOutcome::Transient {
                status: code.as_u16(),
                note: format!("HTTP {}", code.as_u16()),
            };
        }
        Err(_) => {
            return ProbeOutcome::Transient {
                status: 0,
                note: "Timeout".to_owned(),
            };
        }
    };
    let status = resp.status().as_u16();
    if status != 200 {
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        if status == 429 && opencode_free_limit(&text) {
            return ProbeOutcome::IpLimit {
                note: "429 FreeUsageLimitError".to_owned(),
            };
        }
        if is_model_not_found(status, &text) {
            return ProbeOutcome::ModelNotFound {
                note: format!("Model {model} unavailable (HTTP {status})"),
            };
        }
        return ProbeOutcome::Transient {
            status,
            note: format!("HTTP {status}"),
        };
    }
    let guard = ToolGuard::new(prep.allowed_tools);
    let (reply, _) = native_reply::collect(
        resp.into_body(),
        Observer::new(1, Some(guard)),
        Duration::from_secs(20),
    )
    .await;
    let ms = started.elapsed().as_millis() as u64;
    match reply {
        Ok(doc) => {
            let content = doc["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim();
            let finish = doc["choices"][0]["finish_reason"].as_str().unwrap_or("");
            if !content.is_empty() && finish == "stop" {
                ProbeOutcome::Ok { latency_ms: ms }
            } else {
                ProbeOutcome::Transient {
                    status: 200,
                    note: "Incomplete answer".to_owned(),
                }
            }
        }
        Err(_) => ProbeOutcome::Transient {
            status: 200,
            note: "Stream interrupted".to_owned(),
        },
    }
}

async fn probe_wave(
    state: &StandaloneState,
    targets: &[(String, u16)],
    model: &str,
) -> Vec<(String, u16, ProbeOutcome)> {
    let owned: Vec<(String, u16)> = targets.to_vec();
    let futs = owned.into_iter().map(|(id, port)| {
        let (st, m) = (state.clone(), model.to_owned());
        async move { (id, port, probe_opencode(&st, port, &m).await) }
    });
    stream::iter(futs).buffered(4).collect().await
}

pub(super) fn kill_untracked(mut child: Child, work_dir: PathBuf, port: u16) {
    let _ = child.start_kill();
    let _ = std::fs::remove_dir_all(&work_dir);
    release_port(port);
}

/// Safe cleanup variant for callers that already hold `runtime().lock()` (avoids deadlock).
pub(super) fn kill_untracked_locked(
    rt: &mut super::PoolRuntime,
    mut child: Child,
    work_dir: PathBuf,
    port: u16,
) {
    let _ = child.start_kill();
    let _ = std::fs::remove_dir_all(&work_dir);
    if port > 0 {
        rt.used_ports.remove(&port);
    }
}

pub(super) fn start_background(state: StandaloneState) -> Result<(), String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir)
        .ok_or_else(|| "Settings not loaded.".to_owned())?;
    if !psiphon_cfg_enabled(&settings) {
        return Err("Psiphon is turned off. Turn on Psiphon first.".to_owned());
    }
    let (core, bundle_dir) = find_psiphon_bundle().ok_or_else(|| {
        "The Psiphon client is not installed in resources/psiphon (needs psiphon-tunnel-core, psiphon.json, and server-list.dat).".to_owned()
    })?;
    let size = cfg_size(&settings);
    let standby_target = cfg_standby_target(&settings);
    let all_specs = load_region_specs(&settings);
    if all_specs.is_empty() {
        return Err("No Psiphon regions are available.".to_owned());
    }
    let active_models = state.providers.opencode.active_free_models();
    let initial_model = pick_probe_model(&active_models, &[]);

    stop_sync();
    let tmp_dir = state.backend.state_dir.join("psiphon-oc-pool");
    cleanup_stale_dirs(&tmp_dir);
    let _ = std::fs::create_dir_all(&tmp_dir);

    let epoch = {
        let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
        rt.epoch = rt.epoch.wrapping_add(1);
        rt.running = true;
        rt.phase = PoolPhase::Connecting;
        rt.size = size;
        rt.standby_target = standby_target;
        rt.probe_model = initial_model.clone();
        rt.rotations = 0;
        rt.recovered = 0;
        rt.parked = 0;
        rt.zero_round_passes = 0;
        rt.connect_fail_streak = 0;
        rt.last_error.clear();
        rt.last_action = format!(
            "Shuffling {} Psiphon regions & connecting {}…",
            all_specs.len(),
            size.min(all_specs.len())
        );
        rt.epoch
    };
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Psiphon",
        "psiphon://local",
        true,
        false,
    );

    tokio::spawn(async move {
        if !same_epoch(epoch) {
            return;
        }
        let mut region_deck = RegionDeck::new(all_specs);
        let initial = region_deck.draw_initial(size);
        let total_cat = region_deck.total_catalog();
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            for spec in &initial {
                rt.nodes.insert(
                    spec.id.clone(),
                    new_node(spec.clone(), NodeRole::Connecting, "Connecting…".to_owned()),
                );
            }
            rt.deck = Some(region_deck);
            rt.last_action = format!(
                "Connecting {} of {total_cat} Psiphon regions…",
                initial.len()
            );
        }

        let state_dir = state.backend.state_dir.clone();
        let conn_futs = initial.into_iter().map(|spec| {
            let (sd, c, bd, td) = (
                state_dir.clone(),
                core.clone(),
                bundle_dir.clone(),
                tmp_dir.clone(),
            );
            async move {
                let res = connect_spec(&sd, &c, &bd, &td, &spec, epoch).await;
                (spec, res)
            }
        });
        let connected: Vec<_> = stream::iter(conn_futs).buffer_unordered(6).collect().await;
        if !same_epoch(epoch) {
            return;
        }
        let mut probe_targets = Vec::new();
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            rt.phase = PoolPhase::Probing;
            for (spec, res) in connected {
                match res {
                    Ok((port, ip, loc, child, work_dir, stderr_log)) => {
                        if let Some(node) = rt.nodes.get_mut(&spec.id) {
                            node.port = port;
                            node.subnet = subnet_24(&ip).unwrap_or_default();
                            node.exit_ip = ip;
                            node.location = loc;
                            node.leases = Default::default();
                            node.child = Some(child);
                            node.work_dir = work_dir;
                            node.stderr = Some(stderr_log);
                            node.role = NodeRole::Testing;
                            node.note = format!("Testing {initial_model}…");
                            node.updated_at = now_ms();
                            probe_targets.push((spec.id, port));
                        }
                    }
                    Err(err) => {
                        if let Some(node) = rt.nodes.get_mut(&spec.id) {
                            node.role = NodeRole::Recycling;
                            node.reconnect_attempts = 1;
                            node.note = format!("Connect failed ({err}) · will swap");
                            node.updated_at = now_ms();
                        }
                    }
                }
            }
            rt.last_action = format!(
                "Testing {} connected regions with {initial_model}…",
                probe_targets.len()
            );
        }

        let mut active_probe = initial_model.clone();
        let mut probed = probe_wave(&state, &probe_targets, &active_probe).await;
        if !same_epoch(epoch) {
            return;
        }
        if probed
            .iter()
            .any(|(_, _, o)| matches!(o, ProbeOutcome::ModelNotFound { .. }))
        {
            let models = state.providers.opencode.active_free_models();
            let next_model = pick_probe_model(&models, &[active_probe.clone()]);
            if !next_model.eq_ignore_ascii_case(&active_probe) {
                active_probe = next_model;
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.probe_model = active_probe.clone();
                    rt.last_action = format!("Switched probe model to {active_probe} · re-testing…");
                }
                probed = probe_wave(&state, &probe_targets, &active_probe).await;
                if !same_epoch(epoch) {
                    return;
                }
            }
        }

        let ok_cnt = probed
            .iter()
            .filter(|(_, _, o)| matches!(o, ProbeOutcome::Ok { .. }))
            .count();
        let tested_cnt = probed.len();
        let outcomes: Vec<ProbeOutcome> = probed.iter().map(|(_, _, o)| o.clone()).collect();
        let fail_summary = summarize_failures(outcomes.iter());
        let all_transient = should_backoff_on_initial_zero(&outcomes);
        let now = now_ms();

        // Stage 1: Only enter Backoff immediately on uniform transient outages across all tested nodes.
        // 429 FreeUsageLimitError waves keep sweeping the full shuffled region deck instead.
        if ok_cnt == 0 && tested_cnt >= 4 {
            if all_transient {
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.parked = park_all_nodes_locked(&mut rt);
                    let delay = rt.backoff.trigger(
                        format!(
                            "OpenCode Free failed on all {tested_cnt} tested nodes ({fail_summary})"
                        ),
                        true,
                        now,
                    );
                    rt.phase = PoolPhase::Backoff;
                    rt.last_action = format!(
                        "All {tested_cnt} probes failed ({fail_summary}) · backing off {}s",
                        delay / 1000
                    );
                }
            } else {
                let mut switched_model = false;
                let models = state.providers.opencode.active_free_models();
                if let Some(alt_model) = pick_alternate_model(&models, &active_probe)
                    && let Some((sample_id, sample_port, _)) = probed.first().cloned()
                    && let ProbeOutcome::Ok { latency_ms } =
                        probe_opencode(&state, sample_port, &alt_model).await
                    && let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.model_warning = format!(
                        "{active_probe} appears globally limited right now; {alt_model} passed on {sample_id}."
                    );
                    rt.model_warning_at = now;
                    rt.probe_model = alt_model.clone();
                    insert_working_locked(&mut rt, &sample_id, latency_ms, false);
                    for (id, _, _) in &probed {
                        if id != &sample_id {
                            let _ = demote_to_recycling_locked(
                                &mut rt,
                                id,
                                &format!("Primary model limited · re-testing with {alt_model}"),
                            );
                        }
                    }
                    rt.phase = PoolPhase::Sweeping;
                    rt.last_action = format!(
                        "Primary model limited; using {alt_model} & sweeping remaining regions"
                    );
                    switched_model = true;
                }
                if !switched_model {
                    enter_sweep_after_initial(
                        &state,
                        &probed,
                        now,
                        epoch,
                        true,
                        Some(&fail_summary),
                    );
                }
            }
        } else {
            let summary_opt = if ok_cnt == 0 && !fail_summary.is_empty() {
                Some(fail_summary.as_str())
            } else {
                None
            };
            enter_sweep_after_initial(&state, &probed, now, epoch, ok_cnt == 0, summary_opt);
        }

        recycle_loop(state, core, bundle_dir, tmp_dir, epoch).await;
    });
    Ok(())
}

fn enter_sweep_after_initial(
    state: &StandaloneState,
    probed: &[(String, u16, ProbeOutcome)],
    now: u64,
    epoch: u64,
    is_sweep: bool,
    fail_summary: Option<&str>,
) {
    let mut ok_cnt = 0usize;
    let mut seen_working_subs: HashSet<String> = HashSet::new();
    let Ok(mut rt) = runtime().lock() else {
        return;
    };
    if rt.epoch != epoch {
        return;
    }
    let mut order: Vec<&(String, u16, ProbeOutcome)> = probed.iter().collect();
    order.sort_by_key(|(_, _, o)| match o {
        ProbeOutcome::Ok { latency_ms } => *latency_ms,
        _ => u64::MAX,
    });
    for (id, _, outcome) in order {
        match outcome {
            ProbeOutcome::Ok { latency_ms } => {
                let sub = rt
                    .nodes
                    .get(id)
                    .and_then(|n| subnet_24(&n.exit_ip));
                if let Some(ref s) = sub
                    && !seen_working_subs.insert(s.clone())
                {
                    let _ = demote_to_recycling_locked(
                        &mut rt,
                        id,
                        "Duplicate /24 of faster working exit · will swap",
                    );
                    if let Some(n) = rt.nodes.get_mut(id) {
                        n.reconnect_attempts = 1;
                    }
                    continue;
                }
                ok_cnt += 1;
                insert_working_locked(&mut rt, id, *latency_ms, false);
            }
            ProbeOutcome::IpLimit { note } => {
                let ip = demote_to_recycling_locked(
                    &mut rt,
                    id,
                    &format!("{note} · will reconnect/swap"),
                );
                if let Some(ip) = ip.filter(|s| !s.is_empty()) {
                    mark_subnet_burned_locked(&mut rt, &ip, now);
                    mark_spent(&state.backend.state_dir, ROUTE_ID, &ip, SPENT_TTL_MS, now);
                }
            }
            ProbeOutcome::ModelNotFound { note } | ProbeOutcome::Transient { note, .. } => {
                let _ = demote_to_recycling_locked(
                    &mut rt,
                    id,
                    &format!("{note} · queued for retry"),
                );
            }
        }
    }
    let need_refill = rt.active.is_none() || rt.standby.len() < rt.standby_target;
    rt.phase = if !need_refill {
        rt.parked = park_recycling_locked(&mut rt);
        PoolPhase::StandbyFull
    } else if is_sweep || rt.active.is_none() {
        PoolPhase::Sweeping
    } else {
        PoolPhase::Running
    };
    rt.last_action = if ok_cnt == 0
        && !probed.is_empty()
        && let Some(s) = fail_summary.filter(|s| !s.is_empty())
    {
        format!(
            "Initial wave: 0/{} passed ({s}) · sweeping remaining regions…",
            probed.len()
        )
    } else {
        format!(
            "Initial scan done: {ok_cnt} working, {} in waiting bench{}",
            rt.standby.len(),
            if rt.phase == PoolPhase::StandbyFull {
                format!(" ({} extra slots parked)", rt.parked)
            } else {
                String::new()
            }
        )
    };
}
