//! Event-driven recycle/sweep loop, standby liveness & 45-min freshness guard,
//! Stage 3 canary wakeup, and concurrent `buffer_unordered(4)` slot recycler
//! for `psiphon_opencode_pool_worker.rs`.
use super::super::deck::{
    PREFERRED_PROBE_MODEL, ProbeOutcome, RegionDeck, pick_alternate_model, pick_probe_model,
    subnet_24, summarize_failures,
};
use super::super::{
    BURN_COOLDOWN_MS, HANDSHAKE_COOLDOWN_LONG_MS, HANDSHAKE_COOLDOWN_SHORT_MS, MODEL_RECHECK_MS,
    NodeRole, PoolPhase, RegionSpec, SPENT_TTL_MS, STANDBY_STALE_MS, SWEEP_DIAGNOSE_AFTER,
    demote_to_recycling_locked, insert_working_locked, mark_subnet_burned_locked,
    promote_next_active_locked, runtime, sort_standby_locked, wake_notify, working_subnets_locked,
};
use super::{
    connect_spec, kill_untracked, kill_untracked_locked, new_node, park_all_nodes_locked,
    park_recycling_locked, probe_opencode, same_epoch,
};
use crate::gateway::native_psiphon::ROUTE_ID;
use crate::gateway::native_server::StandaloneState;
use crate::gateway::native_vpn_common::{ExitScope, clear_scope_mark, mark_spent, now_ms};
use futures_util::stream::{self, StreamExt};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn target_slots_for(size: usize, total_catalog: usize) -> usize {
    if total_catalog == 0 {
        size
    } else {
        size.min(total_catalog)
    }
}

async fn run_canary(
    state: &StandaloneState,
    core: &Path,
    bundle_dir: &Path,
    tmp_dir: &Path,
    epoch: u64,
) {
    let (specs, probe_model) = {
        let Ok(mut rt) = runtime().lock() else {
            return;
        };
        if rt.epoch != epoch || !rt.running {
            return;
        }
        let now = now_ms();
        let mut drawn = Vec::new();
        let mut in_use: HashSet<String> = rt.nodes.keys().cloned().collect();
        let burned = rt.burned_regions.clone();
        if let Some(ref mut d) = rt.deck {
            for _ in 0..4 {
                let (opt, _) = d.draw_next(&in_use, &burned, now);
                if let Some(s) = opt {
                    in_use.insert(s.id.clone());
                    drawn.push(s);
                }
            }
        }
        rt.last_action = format!("Backoff ended · testing {} canary regions…", drawn.len());
        (drawn, rt.probe_model.clone())
    };
    if specs.is_empty() {
        return;
    }
    let state_dir = state.backend.state_dir.clone();
    let mut passed = 0usize;
    let futs = specs.into_iter().map(|spec| {
        let (sd, c, bd, td, st, m) = (
            state_dir.clone(),
            core.to_path_buf(),
            bundle_dir.to_path_buf(),
            tmp_dir.to_path_buf(),
            state.clone(),
            probe_model.clone(),
        );
        async move {
            let conn = connect_spec(&sd, &c, &bd, &td, &spec, epoch).await;
            match conn {
                Ok((port, ip, loc, child, work_dir, stderr_log)) => {
                    let outcome = probe_opencode(&st, port, &m).await;
                    (
                        spec,
                        Some((port, ip, loc, child, work_dir, stderr_log)),
                        outcome,
                    )
                }
                Err(note) => (spec, None, ProbeOutcome::Transient { status: 0, note }),
            }
        }
    });
    let results: Vec<_> = stream::iter(futs).buffer_unordered(4).collect().await;
    let tested = results.len();
    if !same_epoch(epoch) {
        for (_, conn, _) in results {
            if let Some((port, _, _, child, work_dir, _)) = conn {
                kill_untracked(child, work_dir, port);
            }
        }
        return;
    }
    let now = now_ms();
    let Ok(mut rt) = runtime().lock() else {
        return;
    };
    if rt.epoch != epoch {
        for (_, conn, _) in results {
            if let Some((port, _, _, child, work_dir, _)) = conn {
                kill_untracked_locked(&mut rt, child, work_dir, port);
            }
        }
        return;
    }
    let mut failed_outcomes = Vec::new();
    for (spec, conn, outcome) in results {
        match (conn, outcome) {
            (
                Some((port, ip, loc, child, work_dir, stderr_log)),
                ProbeOutcome::Ok { latency_ms },
            ) => {
                let mut node = new_node(spec.clone(), NodeRole::Testing, "Canary passed".to_owned());
                node.port = port;
                node.subnet = subnet_24(&ip).unwrap_or_default();
                node.exit_ip = ip;
                node.location = loc;
                node.leases = Default::default();
                node.child = Some(child);
                node.work_dir = work_dir;
                node.stderr = Some(stderr_log);
                rt.nodes.insert(spec.id.clone(), node);
                insert_working_locked(&mut rt, &spec.id, latency_ms, true);
                passed += 1;
            }
            (Some((port, _, _, child, work_dir, _)), outcome) => {
                kill_untracked_locked(&mut rt, child, work_dir, port);
                failed_outcomes.push(outcome);
            }
            (None, outcome) => {
                failed_outcomes.push(outcome);
            }
        }
    }
    if passed > 0 {
        rt.backoff.reset();
        rt.zero_round_passes = passed;
        rt.phase = if rt.standby.len() < rt.standby_target {
            PoolPhase::Running
        } else {
            PoolPhase::StandbyFull
        };
        rt.last_action = format!("Canary recovered ({passed} working) · resuming pool refill");
    } else {
        let summary = summarize_failures(failed_outcomes.iter());
        let detail = if summary.is_empty() {
            format!("Canary check failed (0/{tested} passed)")
        } else {
            format!("Canary check failed (0/{tested} passed: {summary})")
        };
        let delay = rt.backoff.trigger(detail, true, now);
        rt.phase = PoolPhase::Backoff;
        rt.last_action = if summary.is_empty() {
            format!("Canary 0/{tested} passed · backing off {}s", delay / 1000)
        } else {
            format!(
                "Canary 0/{tested} passed ({summary}) · backing off {}s",
                delay / 1000
            )
        };
    }
}

pub(super) async fn recycle_loop(
    state: StandaloneState,
    core: PathBuf,
    bundle_dir: PathBuf,
    tmp_dir: PathBuf,
    epoch: u64,
) {
    let mut next_wait_ms: u64 = 4_000;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(next_wait_ms)) => {}
            _ = wake_notify().notified() => {}
        }
        next_wait_ms = 4_000;
        if !same_epoch(epoch) {
            break;
        }

        let (
            in_backoff,
            backoff_due,
            need_refill,
            recheck_primary,
            stale_candidate,
            probe_model,
            batch,
            trigger_exhaust_backoff,
        ) = {
            let Ok(mut rt) = runtime().lock() else {
                break;
            };
            if rt.epoch != epoch || !rt.running {
                break;
            }
            let now = now_ms();
            rt.burned_regions.retain(|_, until| *until > now);
            rt.burned_subnets.retain(|_, until| *until > now);

            if let Some(act_id) = rt.active.clone()
                && let Some(node) = rt.nodes.get_mut(&act_id)
                && let Some(status) = node.child.as_mut().and_then(|c| c.try_wait().ok().flatten())
            {
                let port = node.port;
                let tail = node.stderr_tail();
                node.kill_and_clean();
                if port > 0 {
                    rt.used_ports.remove(&port);
                }
                let _ = demote_to_recycling_locked(&mut rt, &act_id, "Tunnel exited · reconnecting");
                super::super::log_event(
                    &state,
                    "warn",
                    format!(
                        "Active tunnel exited on its own: {act_id} ({status}){tail} · promoting standby"
                    ),
                );
            }

            let standby_ids: Vec<String> = rt.standby.iter().cloned().collect();
            let mut dead_standby = Vec::new();
            for id in standby_ids {
                let Some(status) = rt
                    .nodes
                    .get_mut(&id)
                    .and_then(|n| n.child.as_mut())
                    .and_then(|c| c.try_wait().ok().flatten())
                else {
                    continue;
                };
                let tail = rt
                    .nodes
                    .get(&id)
                    .map(|n| n.stderr_tail())
                    .unwrap_or_default();
                super::super::log_event(
                    &state,
                    "warn",
                    format!("Standby tunnel exited on its own: {id} ({status}){tail}"),
                );
                dead_standby.push(id);
            }
            for id in dead_standby {
                rt.standby.retain(|x| x != &id);
                let mut dead_port = 0;
                if let Some(node) = rt.nodes.get_mut(&id) {
                    dead_port = node.port;
                    node.kill_and_clean();
                    node.role = NodeRole::Recycling;
                    node.reconnect_attempts = 1;
                    node.note = "Standby tunnel exited · replacing".to_owned();
                    node.updated_at = now;
                }
                if dead_port > 0 {
                    rt.used_ports.remove(&dead_port);
                }
            }
            if rt.active.is_none() {
                promote_next_active_locked(&mut rt);
            }

            if rt.phase == PoolPhase::Backoff {
                let due = !rt.backoff.is_active(now);
                (
                    true,
                    due,
                    false,
                    None,
                    None,
                    rt.probe_model.clone(),
                    Vec::new(),
                    None,
                )
            } else {
                let recheck = if !rt.model_warning.is_empty()
                    && now.saturating_sub(rt.model_warning_at) >= MODEL_RECHECK_MS
                    && let Some(act_id) = rt.active.as_deref()
                    && let Some(node) = rt.nodes.get(act_id)
                    && node.port > 0
                {
                    Some((act_id.to_owned(), node.port))
                } else {
                    None
                };

                let need_refill = rt.active.is_none() || rt.standby.len() < rt.standby_target;
                if !need_refill {
                    let parked = park_recycling_locked(&mut rt);
                    if parked > 0 {
                        rt.parked = rt.parked.saturating_add(parked);
                    }
                    rt.phase = PoolPhase::StandbyFull;
                    let stale = rt
                        .standby
                        .iter()
                        .filter_map(|id| {
                            let n = rt.nodes.get(id)?;
                            if n.port > 0 && now.saturating_sub(n.verified_at) >= STANDBY_STALE_MS {
                                Some((id.clone(), n.port, n.verified_at))
                            } else {
                                None
                            }
                        })
                        .min_by_key(|(_, _, v)| *v)
                        .map(|(id, port, _)| (id, port));
                    (
                        false,
                        false,
                        false,
                        recheck,
                        stale,
                        rt.probe_model.clone(),
                        Vec::new(),
                        None,
                    )
                } else {
                    rt.phase = if rt.active.is_none() {
                        PoolPhase::Sweeping
                    } else {
                        PoolPhase::Running
                    };
                    let batch_limit = 4usize;
                    let total_cat = rt.deck.as_ref().map_or(0, RegionDeck::total_catalog);
                    let target_slots = target_slots_for(rt.size, total_cat);
                    let missing = target_slots.saturating_sub(rt.nodes.len());
                    let mut exhaust_msg = None;
                    if missing > 0 {
                        let mut in_use: HashSet<String> = rt.nodes.keys().cloned().collect();
                        let burned = rt.burned_regions.clone();
                        let add_n = missing.min(batch_limit);
                        let empty_working = rt.active.is_none() && rt.standby.is_empty();
                        let mut zero_passes = rt.zero_round_passes;
                        let mut to_insert = Vec::new();
                        if let Some(ref mut d) = rt.deck {
                            for _ in 0..add_n {
                                let (opt, wrapped) = d.draw_next(&in_use, &burned, now);
                                if wrapped && zero_passes == 0 && empty_working {
                                    exhaust_msg = Some(format!(
                                        "All {} Psiphon regions tried without a working OpenCode exit",
                                        d.total_catalog()
                                    ));
                                    break;
                                }
                                if wrapped {
                                    zero_passes = 0;
                                }
                                if let Some(spec) = opt {
                                    in_use.insert(spec.id.clone());
                                    to_insert.push(spec);
                                }
                            }
                        }
                        rt.zero_round_passes = zero_passes;
                        for spec in to_insert {
                            rt.nodes.insert(
                                spec.id.clone(),
                                new_node(spec, NodeRole::Recycling, "Queued from deck…".to_owned()),
                            );
                        }
                    }

                    if let Some(msg) = exhaust_msg {
                        (
                            false,
                            false,
                            true,
                            None,
                            None,
                            rt.probe_model.clone(),
                            Vec::new(),
                            Some(msg),
                        )
                    } else {
                        let mut expired_ports = Vec::new();
                        for node in rt.nodes.values_mut() {
                            if node.role == NodeRole::Recycling
                                && node.drain_until > 0
                                && node.drain_until <= now
                                && (node.leases.count() == 0
                                    || now
                                        >= node
                                            .drain_until
                                            .saturating_add(super::super::INFLIGHT_HARD_CAP_MS))
                            {
                                node.drain_until = 0;
                                if node.child.is_some() || node.port > 0 {
                                    let p = node.port;
                                    node.kill_and_clean();
                                    if p > 0 {
                                        expired_ports.push(p);
                                    }
                                }
                            }
                        }
                        for p in expired_ports {
                            rt.used_ports.remove(&p);
                        }
                        let mut candidates: Vec<(u64, String)> = rt
                            .nodes
                            .values()
                            .filter(|n| {
                                n.role == NodeRole::Recycling
                                    && n.drain_until <= now
                                    && (n.leases.count() == 0
                                        || now
                                            >= n.drain_until
                                                .saturating_add(super::super::INFLIGHT_HARD_CAP_MS))
                            })
                            .map(|n| (n.updated_at, n.spec.id.clone()))
                            .collect();
                        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                        let ids: Vec<String> = candidates
                            .into_iter()
                            .take(batch_limit)
                            .map(|(_, id)| id)
                            .collect();
                        let prefer_fresh_region = rt.active.is_none()
                            && rt
                                .deck
                                .as_ref()
                                .is_some_and(|d| d.round() == 1 && d.remaining() > 0);
                        let mut freed_ports = Vec::new();
                        let mut picks = Vec::new();
                        for id in ids {
                            if let Some(node) = rt.nodes.get_mut(&id) {
                                let old_ip = node.exit_ip.clone();
                                let swap = prefer_fresh_region
                                    || node.reconnect_attempts >= 1
                                    || node.same_ip_count >= 1;
                                let old_port = node.port;
                                node.kill_and_clean();
                                node.failures = 0;
                                if old_port > 0 {
                                    freed_ports.push(old_port);
                                }
                                node.role = NodeRole::Connecting;
                                node.note = if swap {
                                    "Swapping to next deck region…".to_owned()
                                } else {
                                    "Reconnecting once for a new IP…".to_owned()
                                };
                                node.updated_at = now;
                                picks.push((
                                    node.spec.clone(),
                                    old_ip,
                                    node.reconnect_attempts,
                                    node.same_ip_count,
                                    swap,
                                ));
                            }
                        }
                        for p in freed_ports {
                            rt.used_ports.remove(&p);
                        }
                        (
                            false,
                            false,
                            true,
                            recheck,
                            None,
                            rt.probe_model.clone(),
                            picks,
                            None,
                        )
                    }
                }
            }
        };

        if let Some(msg) = trigger_exhaust_backoff {
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                rt.parked = park_all_nodes_locked(&mut rt);
                let delay = rt.backoff.trigger(msg.clone(), false, now_ms());
                rt.phase = PoolPhase::Backoff;
                rt.last_action = format!("{msg} · backing off {}s", delay / 1000);
            }
            continue;
        }

        if in_backoff {
            if backoff_due {
                run_canary(&state, &core, &bundle_dir, &tmp_dir, epoch).await;
            }
            continue;
        }

        if let Some((_act_id, port)) = recheck_primary {
            let outcome = probe_opencode(&state, port, PREFERRED_PROBE_MODEL).await;
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                rt.model_warning_at = now_ms();
                if matches!(outcome, ProbeOutcome::Ok { .. }) {
                    rt.model_warning.clear();
                    rt.probe_model = PREFERRED_PROBE_MODEL.to_owned();
                    rt.last_action =
                        format!("{PREFERRED_PROBE_MODEL} recovered · restored as primary probe");
                }
            }
        }

        if !need_refill {
            if let Some((stale_id, port)) = stale_candidate {
                let outcome = probe_opencode(&state, port, &probe_model).await;
                if !same_epoch(epoch) {
                    return;
                }
                let now = now_ms();
                let mut woke = false;
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    match outcome {
                        ProbeOutcome::Ok { latency_ms } => {
                            if let Some(n) = rt.nodes.get_mut(&stale_id) {
                                n.verified_at = now;
                                n.latency_ms = latency_ms;
                                n.failures = 0;
                                n.updated_at = now;
                            }
                            sort_standby_locked(&mut rt);
                        }
                        ProbeOutcome::IpLimit { note } => {
                            let ip = demote_to_recycling_locked(
                                &mut rt,
                                &stale_id,
                                &format!("Stale check {note} · replacing"),
                            );
                            if let Some(ip) = ip.filter(|s| !s.is_empty()) {
                                mark_subnet_burned_locked(&mut rt, &ip, now);
                                mark_spent(&state.backend.state_dir, ROUTE_ID, &ip, SPENT_TTL_MS, now);
                            }
                            if let Some(n) = rt.nodes.get_mut(&stale_id) {
                                n.reconnect_attempts = 1;
                            }
                            woke = true;
                        }
                        ProbeOutcome::Transient { note, .. } => {
                            let demote = rt.nodes.get_mut(&stale_id).is_some_and(|n| {
                                n.failures = n.failures.saturating_add(1);
                                n.note = format!("Stale check {note}");
                                n.failures >= 2
                            });
                            if demote {
                                let _ = demote_to_recycling_locked(
                                    &mut rt,
                                    &stale_id,
                                    "Stale standby failed twice · replacing",
                                );
                                woke = true;
                            }
                        }
                        ProbeOutcome::ModelNotFound { .. } => {}
                    }
                }
                if woke {
                    wake_notify().notify_one();
                }
            }
            continue;
        }

        if batch.is_empty() {
            continue;
        }

        let futs = batch
            .into_iter()
            .map(|(old_spec, old_ip, attempts, same_ip_cnt, swap)| {
                let (st, c, bd, td, m) = (
                    state.clone(),
                    core.clone(),
                    bundle_dir.clone(),
                    tmp_dir.clone(),
                    probe_model.clone(),
                );
                async move {
                    recycle_one(
                        &st, &c, &bd, &td, &m, old_spec, old_ip, attempts, same_ip_cnt, swap, epoch,
                    )
                    .await
                }
            });
        let outcomes: Vec<bool> = stream::iter(futs).buffer_unordered(4).collect().await;
        let ok_conns = outcomes.iter().filter(|&&b| b).count();
        let fail_conns = outcomes.len().saturating_sub(ok_conns);
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
            && rt.running
        {
            if ok_conns > 0 {
                rt.connect_fail_streak = 0;
                if rt.phase == PoolPhase::Sweeping && rt.active.is_none() {
                    next_wait_ms = 1_500;
                }
            } else if fail_conns > 0 {
                rt.connect_fail_streak = rt.connect_fail_streak.saturating_add(fail_conns as u32);
                if rt.connect_fail_streak >= 4 {
                    let cool_ms = if rt.connect_fail_streak >= 8 {
                        HANDSHAKE_COOLDOWN_LONG_MS
                    } else {
                        HANDSHAKE_COOLDOWN_SHORT_MS
                    };
                    rt.last_action = format!(
                        "Psiphon handshakes timing out ({} in a row) · cooling down {}s before retrying…",
                        rt.connect_fail_streak,
                        cool_ms / 1000
                    );
                    next_wait_ms = cool_ms;
                } else if rt.phase == PoolPhase::Sweeping && rt.active.is_none() {
                    next_wait_ms = 2_500;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn recycle_one(
    state: &StandaloneState,
    core: &Path,
    bundle_dir: &Path,
    tmp_dir: &Path,
    probe_model: &str,
    old_spec: RegionSpec,
    old_ip: String,
    attempts: u32,
    same_ip_cnt: u32,
    swap: bool,
    epoch: u64,
) -> bool {
    if !same_epoch(epoch) {
        return true;
    }
    let target_spec = if swap {
        let Ok(mut rt) = runtime().lock() else {
            return true;
        };
        if rt.epoch != epoch {
            return true;
        }
        let now = now_ms();
        rt.burned_regions
            .insert(old_spec.id.clone(), now.saturating_add(BURN_COOLDOWN_MS));
        let in_use: HashSet<String> = rt.nodes.keys().cloned().collect();
        let burned = rt.burned_regions.clone();
        let empty_working = rt.active.is_none() && rt.standby.is_empty();
        let mut zero_passes = rt.zero_round_passes;
        let drawn = rt.deck.as_mut().and_then(|d| {
            let (opt, wrapped) = d.draw_next(&in_use, &burned, now);
            if wrapped && zero_passes == 0 && empty_working {
                return None;
            }
            if wrapped {
                zero_passes = 0;
            }
            opt
        });
        rt.zero_round_passes = zero_passes;
        if let Some(fresh) = drawn {
            rt.nodes.remove(&old_spec.id);
            rt.nodes.insert(
                fresh.id.clone(),
                new_node(
                    fresh.clone(),
                    NodeRole::Connecting,
                    format!("Swapped from {} · connecting…", old_spec.id),
                ),
            );
            fresh
        } else {
            let should_backoff =
                rt.zero_round_passes == 0 && rt.active.is_none() && rt.standby.is_empty();
            if should_backoff {
                let total = rt.deck.as_ref().map_or(0, RegionDeck::total_catalog);
                rt.parked = park_all_nodes_locked(&mut rt);
                let delay = rt.backoff.trigger(
                    format!("All {total} Psiphon regions tried without a working OpenCode exit"),
                    false,
                    now,
                );
                rt.phase = PoolPhase::Backoff;
                rt.last_action = format!("Full catalog exhausted · backing off {}s", delay / 1000);
                return true;
            }
            old_spec.clone()
        }
    } else {
        tokio::time::sleep(Duration::from_millis(500)).await;
        old_spec.clone()
    };

    let (port, new_ip, new_loc, child, work_dir, stderr_log) = match connect_spec(
        &state.backend.state_dir,
        core,
        bundle_dir,
        tmp_dir,
        &target_spec,
        epoch,
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
                && let Some(node) = rt.nodes.get_mut(&target_spec.id)
            {
                node.role = NodeRole::Recycling;
                node.reconnect_attempts = attempts.saturating_add(1);
                node.note = format!("Reconnect failed ({err}) · will swap");
                node.updated_at = now_ms();
            }
            return false;
        }
    };

    let new_sub = subnet_24(&new_ip);
    let skip_reason = {
        let Ok(mut rt) = runtime().lock() else {
            kill_untracked(child, work_dir, port);
            return true;
        };
        if rt.epoch != epoch {
            kill_untracked_locked(&mut rt, child, work_dir, port);
            return true;
        }
        let now = now_ms();
        let is_same_ip = !swap && !old_ip.is_empty() && new_ip == old_ip;
        let hit_burned = new_sub
            .as_deref()
            .is_some_and(|s| rt.burned_subnets.get(s).is_some_and(|&u| u > now));
        let dup_working = new_sub
            .as_deref()
            .is_some_and(|s| working_subnets_locked(&rt, Some(&target_spec.id)).contains(s));
        let reason = if is_same_ip {
            Some("Reconnect kept same IP · skipping probe & swapping")
        } else if hit_burned {
            Some("Same /24 subnet is burned · skipping probe & swapping")
        } else if dup_working {
            Some("Duplicate /24 of working exit · swapping")
        } else {
            None
        };
        if let Some(msg) = reason {
            kill_untracked_locked(&mut rt, child, work_dir, port);
            if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                node.exit_ip = new_ip.clone();
                node.location = new_loc;
                node.subnet = new_sub.clone().unwrap_or_default();
                node.role = NodeRole::Recycling;
                node.same_ip_count = same_ip_cnt.saturating_add(1);
                node.reconnect_attempts = 1;
                node.note = msg.to_owned();
                node.updated_at = now;
            }
            Some(msg)
        } else {
            if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                node.port = port;
                node.exit_ip = new_ip.clone();
                node.location = new_loc;
                node.subnet = new_sub.clone().unwrap_or_default();
                node.leases = Default::default();
                node.child = Some(child);
                node.work_dir = work_dir;
                node.stderr = Some(stderr_log);
                node.role = NodeRole::Testing;
                node.note = format!("Testing new IP with {probe_model}…");
                node.updated_at = now;
            }
            None
        }
    };
    if skip_reason.is_some() {
        return true;
    }

    let outcome = probe_opencode(state, port, probe_model).await;
    if !same_epoch(epoch) {
        return true;
    }
    let now = now_ms();
    match outcome {
        ProbeOutcome::Ok { latency_ms } => {
            clear_scope_mark(&state.backend.state_dir, ROUTE_ID, &new_ip, ExitScope::OpenCode);
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                insert_working_locked(&mut rt, &target_spec.id, latency_ms, true);
            }
        }
        ProbeOutcome::IpLimit { note } => {
            mark_spent(&state.backend.state_dir, ROUTE_ID, &new_ip, SPENT_TTL_MS, now);
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                mark_subnet_burned_locked(&mut rt, &new_ip, now);
                let mut freed_port = 0u16;
                if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                    freed_port = node.port;
                    node.kill_and_clean();
                    node.role = NodeRole::Recycling;
                    if swap {
                        node.reconnect_attempts = 0;
                        node.note = format!("{note} · will reconnect once for fresh IP");
                    } else {
                        node.reconnect_attempts = 1;
                        node.note = format!("{note} · will swap region");
                    }
                    node.updated_at = now;
                }
                if freed_port > 0 {
                    rt.used_ports.remove(&freed_port);
                }
            }
        }
        ProbeOutcome::ModelNotFound { note } => {
            let models = state.providers.opencode.active_free_models();
            let next = pick_probe_model(&models, &[probe_model.to_owned()]);
            if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                if !next.eq_ignore_ascii_case(probe_model) {
                    rt.probe_model = next;
                }
                let mut freed_port = 0u16;
                if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                    freed_port = node.port;
                    node.kill_and_clean();
                    node.role = NodeRole::Recycling;
                    node.note = format!("{note} · switching probe model");
                    node.updated_at = now;
                }
                if freed_port > 0 {
                    rt.used_ports.remove(&freed_port);
                }
            }
        }
        ProbeOutcome::Transient { note, .. } => {
            let should_diag = if let Ok(mut rt) = runtime().lock()
                && rt.epoch == epoch
            {
                let will_diag = rt.active.is_none()
                    && rt.consecutive_sweep_misses.saturating_add(1) >= SWEEP_DIAGNOSE_AFTER;
                let mut freed_port = 0u16;
                if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                    if !will_diag {
                        freed_port = node.port;
                        node.kill_and_clean();
                    }
                    node.role = NodeRole::Recycling;
                    node.reconnect_attempts = attempts.saturating_add(1);
                    node.note = format!("{note} · will retry/swap");
                    node.updated_at = now;
                }
                if freed_port > 0 {
                    rt.used_ports.remove(&freed_port);
                }
                rt.consecutive_sweep_misses = rt.consecutive_sweep_misses.saturating_add(1);
                will_diag
            } else {
                false
            };
            if should_diag {
                diagnose_mid_sweep(state, &target_spec.id, port, probe_model, epoch).await;
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    let is_promoted = rt
                        .nodes
                        .get(&target_spec.id)
                        .is_some_and(|n| matches!(n.role, NodeRole::Active | NodeRole::Standby));
                    if !is_promoted {
                        let mut freed_port = 0u16;
                        if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                            freed_port = node.port;
                            node.kill_and_clean();
                        }
                        if freed_port > 0 {
                            rt.used_ports.remove(&freed_port);
                        }
                    }
                }
            }
        }
    }
    true
}

/// Mid-sweep uniform-failure diagnosis: after `SWEEP_DIAGNOSE_AFTER` consecutive misses
/// with no active exit, tests 1 alternate active free model before either switching
/// models or backing off cleanly instead of burning all remaining regions.
async fn diagnose_mid_sweep(
    state: &StandaloneState,
    sample_id: &str,
    sample_port: u16,
    current_model: &str,
    epoch: u64,
) {
    let models = state.providers.opencode.active_free_models();
    let Some(alt_model) = pick_alternate_model(&models, current_model) else {
        return;
    };
    let outcome = probe_opencode(state, sample_port, &alt_model).await;
    if !same_epoch(epoch) {
        return;
    }
    let now = now_ms();
    let Ok(mut rt) = runtime().lock() else {
        return;
    };
    if rt.epoch != epoch
        || rt.active.is_some()
        || rt.consecutive_sweep_misses < SWEEP_DIAGNOSE_AFTER
    {
        return;
    }
    match outcome {
        ProbeOutcome::Ok { latency_ms } => {
            rt.model_warning = format!(
                "{current_model} appears globally limited right now; {alt_model} passed on {sample_id}."
            );
            rt.model_warning_at = now;
            rt.probe_model = alt_model.clone();
            rt.consecutive_sweep_misses = 0;
            insert_working_locked(&mut rt, sample_id, latency_ms, true);
            rt.last_action =
                format!("Switched probe to {alt_model} after {SWEEP_DIAGNOSE_AFTER} misses");
        }
        ProbeOutcome::Transient { note, .. } => {
            let misses = rt.consecutive_sweep_misses;
            rt.consecutive_sweep_misses = 0;
            rt.parked = park_all_nodes_locked(&mut rt);
            let delay = rt.backoff.trigger(
                format!(
                    "OpenCode Free returned transient errors on {misses} consecutive nodes ({note})"
                ),
                true,
                now,
            );
            rt.phase = PoolPhase::Backoff;
            rt.last_action = format!(
                "{misses} consecutive transient failures ({note}) · backing off {}s",
                delay / 1000
            );
        }
        ProbeOutcome::IpLimit { .. } | ProbeOutcome::ModelNotFound { .. } => {
            rt.consecutive_sweep_misses = 0;
        }
    }
}
