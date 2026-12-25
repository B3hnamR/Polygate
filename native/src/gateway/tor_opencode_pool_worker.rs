//! Background worker for the standalone Multi-IP Tor OpenCode Auto-Pool.
//! Runs multiple `IsolateSOCKSAuth` circuits over a single Tor Expert Bundle daemon,
//! deduplicates by IPv4 `/24`, pushes burned IPs to `SETCONF ExcludeExitNodes`,
//! checks standby freshness, and backs off cleanly on outages or exhaustion.
use super::{
    MAX_ZERO_SWEEP_CIRCUITS, MODEL_RECHECK_MS, PREFERRED_PROBE_MODEL, STANDBY_STALE_MS,
    TorCircuitNode, TorNodeRole, TorPoolPhase, TorProbeOutcome, cfg_size, cfg_standby_target,
    demote_to_recycling_locked, insert_working_locked, mark_burned_locked, pick_alternate_model,
    pick_probe_model, promote_next_active_locked, runtime, should_backoff_on_initial_zero,
    sort_standby_locked, subnet_24, summarize_failures, wake_notify, working_subnets_locked,
};
use crate::gateway::compatible_exit::Exit;
use crate::gateway::native_reply::{self, Observer};
use crate::gateway::native_routing::opencode_free_limit;
use crate::gateway::native_server::StandaloneState;
use crate::gateway::native_tool_guard::ToolGuard;
use crate::gateway::native_tor;
use crate::gateway::native_vpn_common::{EgressInfo, now_ms, trace_via_proxy_url};
use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn same_epoch(epoch: u64) -> bool {
    runtime()
        .lock()
        .ok()
        .is_some_and(|rt| rt.running && rt.epoch == epoch)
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

pub(super) async fn probe_opencode(
    state: &StandaloneState,
    socks_url: &str,
    model: &str,
) -> TorProbeOutcome {
    static PROBE_SEQ: AtomicU64 = AtomicU64::new(1);
    let started = Instant::now();
    let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut headers = BTreeMap::new();
    headers.insert(
        "x-session-id".to_owned(),
        format!("tor-pool-{}-{seq}", now_ms()),
    );
    let body = json!({
        "model": model,
        "messages": [{ "role": "user", "content": "Reply with just OK" }],
        "max_tokens": 64
    });
    let exit = Exit::Proxy {
        url: socks_url.to_owned(),
    };
    let send = state
        .providers
        .opencode
        .send_chat(exit, "cli", "polygate", headers, body, now_ms());
    let (resp, prep, _) = match tokio::time::timeout(Duration::from_secs(25), send).await {
        Ok(Ok(t)) => t,
        Ok(Err(code)) => {
            return TorProbeOutcome::Transient {
                status: code.as_u16(),
                note: format!("HTTP {}", code.as_u16()),
            };
        }
        Err(_) => {
            return TorProbeOutcome::Transient {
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
            return TorProbeOutcome::IpLimit {
                note: "429 FreeUsageLimitError".to_owned(),
            };
        }
        if is_model_not_found(status, &text) {
            return TorProbeOutcome::ModelNotFound {
                note: format!("Model {model} unavailable (HTTP {status})"),
            };
        }
        return TorProbeOutcome::Transient {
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
                TorProbeOutcome::Ok { latency_ms: ms }
            } else {
                TorProbeOutcome::Transient {
                    status: 200,
                    note: "Incomplete answer".to_owned(),
                }
            }
        }
        Err(_) => TorProbeOutcome::Transient {
            status: 200,
            note: "Stream interrupted".to_owned(),
        },
    }
}

async fn open_circuits(socks_port: u16, seqs: Vec<u64>, concurrency: usize) -> Vec<(u64, Option<EgressInfo>)> {
    let futs = seqs.into_iter().map(|seq| async move {
        let url = native_tor::build_pool_socks_url(socks_port, seq);
        let info = trace_via_proxy_url(Some(&url), 12_000).await;
        (seq, info)
    });
    stream::iter(futs)
        .buffer_unordered(concurrency.clamp(1, 8))
        .collect()
        .await
}

fn alloc_seqs(count: usize, epoch: u64) -> Option<(u16, Vec<u64>, String)> {
    let mut rt = runtime().lock().ok()?;
    if rt.epoch != epoch || !rt.running {
        return None;
    }
    let mut seqs = Vec::with_capacity(count);
    for _ in 0..count {
        let seq = rt.next_seq;
        rt.next_seq = rt.next_seq.wrapping_add(1);
        seqs.push(seq);
    }
    Some((rt.socks_port, seqs, rt.probe_model.clone()))
}

fn clear_non_draining_recycling(rt: &mut super::TorPoolRuntime, now: u64) {
    let dead: Vec<String> = rt
        .nodes
        .values()
        .filter(|n| n.role == TorNodeRole::Recycling && n.drain_until <= now)
        .map(|n| n.id.clone())
        .collect();
    for id in dead {
        rt.nodes.remove(&id);
    }
}

pub(super) fn start_background(state: StandaloneState) -> Result<(), String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let cfg_path = settings
        .pointer("/tor/helperPath")
        .and_then(Value::as_str);
    if native_tor::find_tor(cfg_path, &state.backend.state_dir).is_none() {
        return Err("Tor is not installed. Download the Tor Expert Bundle first.".to_owned());
    }
    let size = cfg_size(&settings);
    let standby_target = cfg_standby_target(&settings);
    let active_models = state.providers.opencode.active_free_models();
    let initial_model = pick_probe_model(&active_models, &[]);

    let epoch = {
        let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
        rt.epoch = rt.epoch.wrapping_add(1);
        rt.running = true;
        rt.phase = TorPoolPhase::Booting;
        rt.size = size;
        rt.standby_target = standby_target;
        rt.active = None;
        rt.standby.clear();
        rt.nodes.clear();
        rt.burned_ips.clear();
        rt.burned_subnets.clear();
        rt.tried_circuits = 0;
        rt.zero_sweep_tested = 0;
        rt.backoff.reset();
        rt.probe_model = initial_model.clone();
        rt.model_warning.clear();
        rt.model_warning_at = 0;
        rt.rotations = 0;
        rt.recovered = 0;
        rt.last_error.clear();
        rt.last_action = "Starting Tor daemon for multi-circuit pool…".to_owned();
        rt.epoch
    };

    tokio::spawn(async move {
        let socks_port = match native_tor::active_ports() {
            Some((sp, _)) => sp,
            None => {
                let (code, doc) = native_tor::connect(&state).await;
                if !same_epoch(epoch) {
                    return;
                }
                if code != 200 {
                    let msg = doc
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Failed to start Tor daemon.")
                        .to_owned();
                    if let Ok(mut rt) = runtime().lock()
                        && rt.epoch == epoch
                    {
                        rt.last_error = msg;
                        rt.running = false;
                        rt.phase = TorPoolPhase::Idle;
                    }
                    return;
                }
                match native_tor::active_ports() {
                    Some((sp, _)) => sp,
                    None => return,
                }
            }
        };

        let init_seqs = if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            rt.socks_port = socks_port;
            let mut seqs = Vec::with_capacity(size);
            for _ in 0..size {
                let seq = rt.next_seq;
                rt.next_seq = rt.next_seq.wrapping_add(1);
                seqs.push(seq);
            }
            rt.last_action = format!("Opening {size} isolated Tor circuits…");
            seqs
        } else {
            return;
        };

        let opened = open_circuits(socks_port, init_seqs, 8).await;
        if !same_epoch(epoch) {
            return;
        }

        let mut seen_ips = HashSet::new();
        let mut seen_subs = HashSet::new();
        let mut probe_targets = Vec::new();
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            rt.phase = TorPoolPhase::Probing;
            for (seq, info_opt) in opened {
                let Some(info) = info_opt else {
                    continue;
                };
                if !seen_ips.insert(info.ip.clone()) {
                    continue;
                }
                let sub = subnet_24(&info.ip).unwrap_or_default();
                if !sub.is_empty() && !seen_subs.insert(sub.clone()) {
                    continue;
                }
                let id = format!("c{seq}");
                rt.nodes.insert(
                    id.clone(),
                    TorCircuitNode {
                        id: id.clone(),
                        circuit_seq: seq,
                        socks_port,
                        exit_ip: info.ip.clone(),
                        subnet: sub,
                        loc: info.loc,
                        colo: info.colo,
                        role: TorNodeRole::Testing,
                        latency_ms: 0,
                        verified_at: 0,
                        drain_until: 0,
                        failures: 0,
                        note: format!("Testing {initial_model}…"),
                        updated_at: now_ms(),
                    },
                );
                rt.tried_circuits = rt.tried_circuits.saturating_add(1);
                probe_targets.push((id, native_tor::build_pool_socks_url(socks_port, seq)));
            }
            rt.last_action = format!(
                "Testing {} unique /24 Tor circuits with {initial_model}…",
                probe_targets.len()
            );
        }

        let mut active_probe = initial_model;
        let mut probed = probe_wave(&state, &probe_targets, &active_probe).await;
        if !same_epoch(epoch) {
            return;
        }
        if probed
            .iter()
            .any(|(_, _, o)| matches!(o, TorProbeOutcome::ModelNotFound { .. }))
        {
            let models = state.providers.opencode.active_free_models();
            let next_model = pick_probe_model(&models, &[active_probe.clone()]);
            if !next_model.eq_ignore_ascii_case(&active_probe) {
                active_probe = next_model;
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.probe_model = active_probe.clone();
                }
                probed = probe_wave(&state, &probe_targets, &active_probe).await;
                if !same_epoch(epoch) {
                    return;
                }
            }
        }

        let outcomes: Vec<TorProbeOutcome> = probed.iter().map(|(_, _, o)| o.clone()).collect();
        let ok_cnt = outcomes
            .iter()
            .filter(|o| matches!(o, TorProbeOutcome::Ok { .. }))
            .count();
        let summary = summarize_failures(outcomes.iter());
        let now = now_ms();

        if ok_cnt == 0 && should_backoff_on_initial_zero(&outcomes) {
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                rt.nodes.clear();
                let delay = rt.backoff.trigger(
                    format!("OpenCode Free failed on all {} Tor circuits ({summary})", outcomes.len()),
                    now,
                );
                rt.phase = TorPoolPhase::Backoff;
                rt.last_action = format!(
                    "All {} probes failed ({summary}) · backing off {}s",
                    outcomes.len(),
                    delay / 1000
                );
            }
        } else {
            let mut switched_alt = false;
            if ok_cnt == 0
                && outcomes.len() >= 4
                && let Some(alt) =
                    pick_alternate_model(&state.providers.opencode.active_free_models(), &active_probe)
                && let Some((sample_id, sample_url, _)) = probed.first().cloned()
                && let TorProbeOutcome::Ok { latency_ms } =
                    probe_opencode(&state, &sample_url, &alt).await
                && let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                rt.model_warning = format!(
                    "{active_probe} appears limited right now; {alt} passed on Tor {sample_id}."
                );
                rt.model_warning_at = now;
                rt.probe_model = alt.clone();
                insert_working_locked(&mut rt, &sample_id, latency_ms, false);
                for (id, _, _) in &probed {
                    if id != &sample_id {
                        rt.nodes.remove(id);
                    }
                }
                rt.phase = TorPoolPhase::Sweeping;
                rt.last_action = format!("Switched to {alt}; sweeping fresh Tor circuits");
                switched_alt = true;
            }
            if !switched_alt {
                let mut newly_burned = Vec::new();
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    let mut order: Vec<&(String, String, TorProbeOutcome)> = probed.iter().collect();
                    order.sort_by_key(|(_, _, o)| match o {
                        TorProbeOutcome::Ok { latency_ms } => *latency_ms,
                        _ => u64::MAX,
                    });
                    for (id, _, outcome) in order {
                        match outcome {
                            TorProbeOutcome::Ok { latency_ms } => {
                                insert_working_locked(&mut rt, id, *latency_ms, false);
                            }
                            TorProbeOutcome::IpLimit { .. } => {
                                if let Some(n) = rt.nodes.remove(id) {
                                    mark_burned_locked(&mut rt, &n.exit_ip, now);
                                    newly_burned.push(n.exit_ip);
                                }
                                rt.zero_sweep_tested = rt.zero_sweep_tested.saturating_add(1);
                            }
                            TorProbeOutcome::ModelNotFound { .. } | TorProbeOutcome::Transient { .. } => {
                                rt.nodes.remove(id);
                                rt.zero_sweep_tested = rt.zero_sweep_tested.saturating_add(1);
                            }
                        }
                    }
                    let need_refill = rt.active.is_none() || rt.standby.len() < rt.standby_target;
                    rt.phase = if !need_refill {
                        TorPoolPhase::StandbyFull
                    } else if rt.active.is_none() {
                        TorPoolPhase::Sweeping
                    } else {
                        TorPoolPhase::Running
                    };
                    rt.last_action = if ok_cnt == 0 && !summary.is_empty() {
                        format!(
                            "Initial wave: 0/{} passed ({summary}) · excluding & sweeping fresh circuits…",
                            probed.len()
                        )
                    } else {
                        format!(
                            "Initial scan done: {ok_cnt} working, {} in waiting bench",
                            rt.standby.len()
                        )
                    };
                }
                if !newly_burned.is_empty() {
                    let _ = native_tor::exclude_burned_ips(&state.backend.state_dir, &newly_burned).await;
                }
            }
        }

        recycle_loop(state, epoch).await;
    });
    Ok(())
}

async fn probe_wave(
    state: &StandaloneState,
    targets: &[(String, String)],
    model: &str,
) -> Vec<(String, String, TorProbeOutcome)> {
    let futs = targets.iter().cloned().map(|(id, url)| {
        let (st, m) = (state.clone(), model.to_owned());
        async move {
            let outcome = probe_opencode(&st, &url, &m).await;
            (id, url, outcome)
        }
    });
    stream::iter(futs).buffer_unordered(4).collect().await
}

async fn run_canary(state: &StandaloneState, epoch: u64) {
    let Some((socks_port, seqs, probe_model)) = alloc_seqs(4, epoch) else {
        return;
    };
    if let Ok(mut rt) = runtime().lock()
        && rt.epoch == epoch
    {
        rt.last_action = format!("Backoff ended · testing {} canary Tor circuits…", seqs.len());
    }
    let opened = open_circuits(socks_port, seqs, 4).await;
    if !same_epoch(epoch) {
        return;
    }
    let mut targets = Vec::new();
    let mut meta = Vec::new();
    for (seq, info_opt) in opened {
        if let Some(info) = info_opt {
            let id = format!("c{seq}");
            targets.push((id.clone(), native_tor::build_pool_socks_url(socks_port, seq)));
            meta.push((id, seq, info));
        }
    }
    let probed = probe_wave(state, &targets, &probe_model).await;
    if !same_epoch(epoch) {
        return;
    }
    let now = now_ms();
    let mut passed = 0usize;
    let mut failed_outcomes = Vec::new();
    let mut newly_burned = Vec::new();
    if let Ok(mut rt) = runtime().lock()
        && rt.epoch == epoch
    {
        for (id, _, outcome) in probed {
            let found = meta.iter().find(|(mid, _, _)| mid == &id).cloned();
            match (found, outcome) {
                (Some((_, seq, info)), TorProbeOutcome::Ok { latency_ms }) => {
                    rt.nodes.insert(
                        id.clone(),
                        TorCircuitNode {
                            id: id.clone(),
                            circuit_seq: seq,
                            socks_port,
                            exit_ip: info.ip.clone(),
                            subnet: subnet_24(&info.ip).unwrap_or_default(),
                            loc: info.loc,
                            colo: info.colo,
                            role: TorNodeRole::Testing,
                            latency_ms,
                            verified_at: now,
                            drain_until: 0,
                            failures: 0,
                            note: "Canary passed".to_owned(),
                            updated_at: now,
                        },
                    );
                    rt.tried_circuits = rt.tried_circuits.saturating_add(1);
                    insert_working_locked(&mut rt, &id, latency_ms, true);
                    passed += 1;
                }
                (Some((_, _, info)), TorProbeOutcome::IpLimit { note }) => {
                    mark_burned_locked(&mut rt, &info.ip, now);
                    newly_burned.push(info.ip);
                    failed_outcomes.push(TorProbeOutcome::IpLimit { note });
                }
                (_, o) => failed_outcomes.push(o),
            }
        }
        if passed > 0 {
            rt.backoff.reset();
            rt.zero_sweep_tested = 0;
            rt.phase = if rt.standby.len() < rt.standby_target {
                TorPoolPhase::Running
            } else {
                TorPoolPhase::StandbyFull
            };
            rt.last_action = format!("Tor canary recovered ({passed} working) · resuming pool");
        } else {
            let tested = targets.len().max(1);
            let summary = summarize_failures(failed_outcomes.iter());
            let detail = if summary.is_empty() {
                format!("Tor canary check failed (0/{tested} passed)")
            } else {
                format!("Tor canary check failed (0/{tested} passed: {summary})")
            };
            let delay = rt.backoff.trigger(detail, now);
            rt.phase = TorPoolPhase::Backoff;
            rt.last_action = if summary.is_empty() {
                format!("Canary 0/{tested} passed · backing off {}s", delay / 1000)
            } else {
                format!("Canary 0/{tested} passed ({summary}) · backing off {}s", delay / 1000)
            };
        }
    }
    if !newly_burned.is_empty() {
        let _ = native_tor::exclude_burned_ips(&state.backend.state_dir, &newly_burned).await;
    }
}

async fn recycle_loop(state: StandaloneState, epoch: u64) {
    let mut next_wait_ms = 4_000u64;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(next_wait_ms)) => {}
            _ = wake_notify().notified() => {}
        }
        next_wait_ms = 4_000;
        if !same_epoch(epoch) {
            break;
        }

        let Some((socks_port, _)) = native_tor::active_ports() else {
            let (code, doc) = native_tor::connect(&state).await;
            if !same_epoch(epoch) {
                break;
            }
            if code != 200 {
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    rt.last_error = doc
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Tor daemon disconnected.")
                        .to_owned();
                }
                next_wait_ms = 10_000;
                continue;
            }
            continue;
        };

        let (in_backoff, backoff_due, need_refill, recheck_primary, stale_opt, probe_model, batch_seqs, exhaust_backoff) = {
            let Ok(mut rt) = runtime().lock() else {
                break;
            };
            if rt.epoch != epoch || !rt.running {
                break;
            }
            rt.socks_port = socks_port;
            let now = now_ms();
            rt.burned_subnets.retain(|_, until| *until > now);
            clear_non_draining_recycling(&mut rt, now);
            if rt.active.is_none() {
                promote_next_active_locked(&mut rt);
            }
            if rt.phase == TorPoolPhase::Backoff {
                (true, !rt.backoff.is_active(now), false, None, None, rt.probe_model.clone(), Vec::new(), false)
            } else {
                let recheck = if !rt.model_warning.is_empty()
                    && now.saturating_sub(rt.model_warning_at) >= MODEL_RECHECK_MS
                    && let Some(act_id) = rt.active.as_deref()
                    && let Some(n) = rt.nodes.get(act_id)
                    && n.socks_port > 0
                {
                    Some(native_tor::build_pool_socks_url(n.socks_port, n.circuit_seq))
                } else {
                    None
                };
                let need_refill = rt.active.is_none() || rt.standby.len() < rt.standby_target;
                if !need_refill {
                    rt.phase = TorPoolPhase::StandbyFull;
                    let stale = rt
                        .standby
                        .iter()
                        .filter_map(|id| {
                            let n = rt.nodes.get(id)?;
                            (n.socks_port > 0 && now.saturating_sub(n.verified_at) >= STANDBY_STALE_MS)
                                .then(|| (id.clone(), native_tor::build_pool_socks_url(n.socks_port, n.circuit_seq), n.verified_at))
                        })
                        .min_by_key(|(_, _, v)| *v)
                        .map(|(id, url, _)| (id, url));
                    (false, false, false, recheck, stale, rt.probe_model.clone(), Vec::new(), false)
                } else if rt.active.is_none() && rt.standby.is_empty() && rt.zero_sweep_tested >= MAX_ZERO_SWEEP_CIRCUITS {
                    (false, false, true, None, None, rt.probe_model.clone(), Vec::new(), true)
                } else {
                    rt.phase = if rt.active.is_none() { TorPoolPhase::Sweeping } else { TorPoolPhase::Running };
                    let count = if rt.active.is_none() { 6 } else { 4 };
                    let mut seqs = Vec::with_capacity(count);
                    for _ in 0..count {
                        let s = rt.next_seq;
                        rt.next_seq = rt.next_seq.wrapping_add(1);
                        seqs.push(s);
                    }
                    (false, false, true, recheck, None, rt.probe_model.clone(), seqs, false)
                }
            }
        };

        if exhaust_backoff {
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                let tried = rt.zero_sweep_tested;
                rt.zero_sweep_tested = 0;
                let delay = rt.backoff.trigger(
                    format!("Tried {tried} unique /24 Tor circuits with 0 working exits"),
                    now_ms(),
                );
                rt.phase = TorPoolPhase::Backoff;
                rt.last_action = format!("Exhausted {tried} unique /24 Tor circuits · backing off {}s", delay / 1000);
            }
            continue;
        }

        if in_backoff {
            if backoff_due {
                run_canary(&state, epoch).await;
            }
            continue;
        }

        if let Some(url) = recheck_primary
            && matches!(probe_opencode(&state, &url, PREFERRED_PROBE_MODEL).await, TorProbeOutcome::Ok { .. })
            && let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            rt.model_warning.clear();
            rt.model_warning_at = now_ms();
            rt.probe_model = PREFERRED_PROBE_MODEL.to_owned();
            rt.last_action = format!("{PREFERRED_PROBE_MODEL} recovered · restored as primary probe");
        }

        if !need_refill {
            if let Some((stale_id, url)) = stale_opt {
                let outcome = probe_opencode(&state, &url, &probe_model).await;
                if !same_epoch(epoch) {
                    return;
                }
                let now = now_ms();
                let mut burned_ip = None;
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    match outcome {
                        TorProbeOutcome::Ok { latency_ms } => {
                            if let Some(n) = rt.nodes.get_mut(&stale_id) {
                                n.verified_at = now;
                                n.latency_ms = latency_ms;
                                n.failures = 0;
                                n.updated_at = now;
                            }
                            sort_standby_locked(&mut rt);
                        }
                        TorProbeOutcome::IpLimit { .. } => {
                            burned_ip = demote_to_recycling_locked(&mut rt, &stale_id, "Stale check 429 · replacing");
                            if let Some(ref ip) = burned_ip {
                                mark_burned_locked(&mut rt, ip, now);
                            }
                        }
                        TorProbeOutcome::Transient { note, .. } => {
                            let demote = rt.nodes.get_mut(&stale_id).is_some_and(|n| {
                                n.failures = n.failures.saturating_add(1);
                                n.note = format!("Stale check {note}");
                                n.failures >= 2
                            });
                            if demote {
                                let _ = demote_to_recycling_locked(&mut rt, &stale_id, "Stale circuit failed twice · replacing");
                            }
                        }
                        TorProbeOutcome::ModelNotFound { .. } => {}
                    }
                }
                if let Some(ip) = burned_ip.filter(|s| !s.is_empty()) {
                    let _ = native_tor::exclude_burned_ips(&state.backend.state_dir, &[ip]).await;
                }
            }
            continue;
        }

        let opened = open_circuits(socks_port, batch_seqs, 6).await;
        if !same_epoch(epoch) {
            return;
        }
        let mut targets = Vec::new();
        let mut meta = Vec::new();
        let mut batch_subs = HashSet::new();
        if let Ok(rt) = runtime().lock()
            && rt.epoch == epoch
        {
            let now = now_ms();
            let working_subs = working_subnets_locked(&rt, None);
            for (seq, info_opt) in opened {
                let Some(info) = info_opt else { continue; };
                if rt.burned_ips.contains(&info.ip) {
                    continue;
                }
                let sub = subnet_24(&info.ip).unwrap_or_default();
                if !sub.is_empty()
                    && (rt.burned_subnets.get(&sub).is_some_and(|&u| u > now)
                        || working_subs.contains(&sub)
                        || !batch_subs.insert(sub.clone()))
                {
                    continue;
                }
                let id = format!("c{seq}");
                targets.push((id.clone(), native_tor::build_pool_socks_url(socks_port, seq)));
                meta.push((id, seq, info, sub));
            }
        }
        if !targets.is_empty() {
            let probed = probe_wave(&state, &targets, &probe_model).await;
            if !same_epoch(epoch) {
                return;
            }
            let now = now_ms();
            let mut newly_burned = Vec::new();
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                for (id, _, outcome) in probed {
                    let found = meta.iter().find(|(mid, _, _, _)| mid == &id).cloned();
                    let Some((_, seq, info, sub)) = found else { continue; };
                    rt.tried_circuits = rt.tried_circuits.saturating_add(1);
                    match outcome {
                        TorProbeOutcome::Ok { latency_ms } => {
                            rt.nodes.insert(
                                id.clone(),
                                TorCircuitNode {
                                    id: id.clone(),
                                    circuit_seq: seq,
                                    socks_port,
                                    exit_ip: info.ip,
                                    subnet: sub,
                                    loc: info.loc,
                                    colo: info.colo,
                                    role: TorNodeRole::Testing,
                                    latency_ms,
                                    verified_at: now,
                                    drain_until: 0,
                                    failures: 0,
                                    note: "Verified".to_owned(),
                                    updated_at: now,
                                },
                            );
                            insert_working_locked(&mut rt, &id, latency_ms, true);
                        }
                        TorProbeOutcome::IpLimit { .. } => {
                            mark_burned_locked(&mut rt, &info.ip, now);
                            newly_burned.push(info.ip);
                            rt.zero_sweep_tested = rt.zero_sweep_tested.saturating_add(1);
                        }
                        TorProbeOutcome::ModelNotFound { .. } | TorProbeOutcome::Transient { .. } => {
                            rt.zero_sweep_tested = rt.zero_sweep_tested.saturating_add(1);
                        }
                    }
                }
                if rt.phase == TorPoolPhase::Sweeping && rt.active.is_none() {
                    next_wait_ms = 1_500;
                }
            }
            if !newly_burned.is_empty() {
                let _ = native_tor::exclude_burned_ips(&state.backend.state_dir, &newly_burned).await;
            }
        } else if runtime().lock().ok().is_some_and(|rt| rt.phase == TorPoolPhase::Sweeping && rt.active.is_none()) {
            next_wait_ms = 1_500;
        }
    }
}
