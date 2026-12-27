//! Background engine for Surfshark OpenCode Auto-Pool v2:
//! startup hygiene, dynamic probe-model selection, Stage 1 uniform-failure diagnosis,
//! and handoff to `surfshark_opencode_pool_recycle.rs`.
#[path = "surfshark_opencode_pool_recycle.rs"]
mod recycle;
use recycle::recycle_loop;
use super::deck::{
    ProbeOutcome, RegionDeck, pick_alternate_model, pick_probe_model,
    should_backoff_on_initial_zero, subnet_24, summarize_failures,
};
use super::{
    DEFAULT_ADDRESS, NodeRole, POOL_PORT_BASE, PoolNode, PoolPhase, SPENT_TTL_MS, ServerSpec,
    cfg_size, cfg_standby_target, demote_to_recycling_locked, insert_working_locked,
    mark_subnet_burned_locked, runtime, stop_sync,
};
use crate::gateway::compatible_exit::Exit;
use crate::gateway::native_reply::{self, Observer};
use crate::gateway::native_routing::opencode_free_limit;
use crate::gateway::native_server::StandaloneState;
use crate::gateway::native_surfshark::{
    LIST_URLS, ROUTE_ID, build_surfshark_wireproxy_conf, parse_servers,
};
use crate::gateway::native_tool_guard::ToolGuard;
use crate::gateway::native_vpn_common::{
    bind_child_to_job, ensure_managed_route, find_wireproxy, free_port, hide_window, mark_spent,
    now_ms, restrict_file_perms, trace_via_socks,
};
use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

fn parse_specs(list: &[Value]) -> Vec<ServerSpec> {
    list.iter()
        .filter_map(|s| {
            Some(ServerSpec {
                id: s.get("id")?.as_str()?.to_owned(),
                host: s.get("host")?.as_str()?.to_owned(),
                pub_key: s.get("pubKey")?.as_str()?.to_owned(),
                country: s.get("country").and_then(Value::as_str).unwrap_or("").to_owned(),
                location: s.get("location").and_then(Value::as_str).unwrap_or("").to_owned(),
            })
        })
        .collect()
}

pub(super) fn new_node(spec: ServerSpec, role: NodeRole, note: String) -> PoolNode {
    PoolNode {
        spec,
        port: 0,
        exit_ip: String::new(),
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
        conf_path: PathBuf::new(),
        child: None,
        stderr: None,
        leases: Default::default(),
    }
}

fn cleanup_stale_confs(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("conf") {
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

pub(super) async fn connect_spec(
    wireproxy: &Path,
    tmp_dir: &Path,
    private_key: &str,
    address: &str,
    spec: &ServerSpec,
    epoch: u64,
) -> Result<(u16, String, Child, PathBuf, super::StderrLog), String> {
    let port = alloc_port(epoch).ok_or_else(|| "no free port or stopped".to_owned())?;
    let conf = build_surfshark_wireproxy_conf(private_key, address, &spec.pub_key, &spec.host, port)
        .map_err(|e| {
            release_port(port);
            e.to_owned()
        })?;
    let _ = std::fs::create_dir_all(tmp_dir);
    let conf_path = tmp_dir.join(format!("{}-{}-{}.conf", spec.id, port, now_ms()));
    if let Err(e) = std::fs::write(&conf_path, conf.as_bytes()) {
        release_port(port);
        return Err(format!("write conf: {e}"));
    }
    restrict_file_perms(&conf_path);

    let mut cmd = Command::new(wireproxy);
    hide_window(&mut cmd);
    cmd.arg("-c")
        .arg(&conf_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&conf_path);
            release_port(port);
            return Err(format!("spawn wireproxy: {e}"));
        }
    };
    bind_child_to_job(&child);
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(_)) = lines.next_line().await {}
        });
    }
    let last_stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let stderr_buf = std::sync::Arc::clone(&last_stderr);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty()
                    && let Ok(mut slot) = stderr_buf.lock()
                {
                    let snippet: String = trimmed.chars().take(80).collect();
                    *slot = snippet;
                }
            }
        });
    }

    let stderr_tail = |buf: &std::sync::Arc<std::sync::Mutex<String>>| -> String {
        buf.lock()
            .ok()
            .map(|s| s.clone())
            .filter(|s| !s.is_empty())
            .map(|s| format!(": {s}"))
            .unwrap_or_default()
    };

    let deadline = Instant::now() + Duration::from_secs(18);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let mut deleted = false;
    let mut tries = 0usize;
    while Instant::now() < deadline {
        tries += 1;
        if runtime().lock().ok().is_none_or(|rt| rt.epoch != epoch) {
            let _ = child.start_kill();
            let _ = std::fs::remove_file(&conf_path);
            release_port(port);
            return Err("stopped".to_owned());
        }
        if let Ok(Some(st)) = child.try_wait() {
            let _ = std::fs::remove_file(&conf_path);
            release_port(port);
            return Err(format!("wireproxy exited ({st}){}", stderr_tail(&last_stderr)));
        }
        if let Some(info) = trace_via_socks(port, 4000).await {
            let _ = std::fs::remove_file(&conf_path);
            return Ok((port, info.ip, child, conf_path, last_stderr));
        }
        if !deleted && tries >= 2 {
            let _ = std::fs::remove_file(&conf_path);
            deleted = true;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    let _ = child.start_kill();
    let _ = std::fs::remove_file(&conf_path);
    release_port(port);
    Err(format!("handshake timeout{}", stderr_tail(&last_stderr)))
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
    use std::sync::atomic::{AtomicU64, Ordering};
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
        format!("ss-pool-{}-{port}-{seq}", now_ms()),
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

async fn load_server_specs(state: &StandaloneState) -> Result<Vec<ServerSpec>, String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if let Some(arr) = settings.pointer("/surfshark/servers").and_then(Value::as_array)
        && !arr.is_empty()
    {
        return Ok(parse_specs(arr));
    }
    for url in LIST_URLS {
        if let Ok(resp) = state
            .backend
            .client
            .get(*url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            && resp.status().is_success()
            && let Ok(doc) = resp.json::<Value>().await
        {
            let parsed = parse_servers(&doc);
            if !parsed.is_empty() {
                return Ok(parse_specs(&parsed));
            }
        }
    }
    Err("Could not load Surfshark server list.".to_owned())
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

pub(super) fn kill_untracked(mut child: Child, conf_path: PathBuf, port: u16) {
    let _ = child.start_kill();
    let _ = std::fs::remove_file(&conf_path);
    release_port(port);
}

/// Safe cleanup variant for callers that already hold `runtime().lock()` (avoids deadlock).
pub(super) fn kill_untracked_locked(
    rt: &mut super::PoolRuntime,
    mut child: Child,
    conf_path: PathBuf,
    port: u16,
) {
    let _ = child.start_kill();
    let _ = std::fs::remove_file(&conf_path);
    if port > 0 {
        rt.used_ports.remove(&port);
    }
}

pub(super) fn start_background(state: StandaloneState) -> Result<(), String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir)
        .ok_or_else(|| "Settings not loaded.".to_owned())?;
    if settings
        .pointer("/surfshark/enabled")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Err("Surfshark is turned off. Turn on Surfshark first.".to_owned());
    }
    let wireproxy = find_wireproxy().ok_or_else(|| {
        "The WireGuard client (wireproxy) is not installed in resources/surfshark.".to_owned()
    })?;
    let private_key = settings
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Save your Surfshark WireGuard key pair first.".to_owned())?
        .to_owned();
    let address = settings
        .pointer("/surfshark/address")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_ADDRESS)
        .to_owned();
    let size = cfg_size(&settings);
    let standby_target = cfg_standby_target(&settings);
    let active_models = state.providers.opencode.active_free_models();
    let initial_model = pick_probe_model(&active_models, &[]);

    stop_sync();
    let tmp_dir = state.backend.state_dir.join("surfshark-oc-pool");
    cleanup_stale_confs(&tmp_dir);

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
        rt.last_action = format!("Shuffling Surfshark catalog & connecting {size} locations…");
        rt.epoch
    };
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Surfshark",
        "surfshark://local",
        true,
        false,
    );

    tokio::spawn(async move {
        let all_specs = match load_server_specs(&state).await {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => {
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.last_error = "Surfshark server list was empty.".to_owned();
                    rt.running = false;
                    rt.phase = PoolPhase::Idle;
                }
                return;
            }
            Err(e) => {
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.last_error = e;
                    rt.running = false;
                    rt.phase = PoolPhase::Idle;
                }
                return;
            }
        };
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
                "Connecting {} of {total_cat} Surfshark locations…",
                initial.len()
            );
        }

        let conn_futs = initial.into_iter().map(|spec| {
            let (wp, td, pk, ad) = (wireproxy.clone(), tmp_dir.clone(), private_key.clone(), address.clone());
            async move {
                let res = connect_spec(&wp, &td, &pk, &ad, &spec, epoch).await;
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
                    Ok((port, ip, child, conf_path, stderr_log)) => {
                        if let Some(node) = rt.nodes.get_mut(&spec.id) {
                            node.port = port;
                            node.subnet = subnet_24(&ip).unwrap_or_default();
                            node.exit_ip = ip;
                            node.leases = Default::default();
                            node.child = Some(child);
                            node.conf_path = conf_path;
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
                "Testing {} connected locations with {initial_model}…",
                probe_targets.len()
            );
        }

        let mut active_probe = initial_model.clone();
        let mut probed = probe_wave(&state, &probe_targets, &active_probe).await;
        if !same_epoch(epoch) {
            return;
        }
        // If the chosen model returned 404/410, switch once to another active free model.
        if probed.iter().any(|(_, _, o)| matches!(o, ProbeOutcome::ModelNotFound { .. })) {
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
        // 429 FreeUsageLimitError waves keep sweeping the full 142-region shuffled deck instead.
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
                        "Primary model limited; using {alt_model} & sweeping remaining locations"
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

        recycle_loop(state, wireproxy, tmp_dir, private_key, address, epoch).await;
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
    // Sort passing probes fastest-first so fastest /24 wins deduplication and Active slot.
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
            "Initial wave: 0/{} passed ({s}) · sweeping remaining locations…",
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

