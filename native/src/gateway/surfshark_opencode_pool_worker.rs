//! Background connect, OpenCode probe, and continuous recycle/swap loop for
//! `surfshark_opencode_pool.rs`. Split out so both files stay well under 1,000 lines.
use super::{
    BURN_COOLDOWN_MS, DEFAULT_ADDRESS, NodeRole, POOL_PORT_BASE, PoolNode, PoolPhase, ServerSpec,
    SPENT_TTL_MS, cfg_size, demote_to_recycling_locked, insert_working_locked, runtime,
    stop_sync,
};
use crate::gateway::compatible_exit::Exit;
use crate::gateway::native_reply::{self, Observer};
use crate::gateway::native_routing::opencode_free_limit;
use crate::gateway::native_server::StandaloneState;
use crate::gateway::native_surfshark::{
    LIST_URLS, ROUTE_ID, build_surfshark_wireproxy_conf, parse_servers, stop_all_sync,
};
use crate::gateway::native_tool_guard::ToolGuard;
use crate::gateway::native_vpn_common::{
    ExitScope, clear_scope_mark, ensure_managed_route, find_wireproxy, free_port, hide_window,
    mark_spent, now_ms, restrict_file_perms, trace_via_socks,
};
use futures_util::stream::{self, StreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

fn shuffle_in_place<T>(items: &mut [T]) {
    let rng = SystemRandom::new();
    for i in (1..items.len()).rev() {
        let mut buf = [0u8; 8];
        let _ = rng.fill(&mut buf);
        let j = (u64::from_le_bytes(buf) as usize) % (i + 1);
        items.swap(i, j);
    }
}

fn parse_specs(list: &[Value]) -> Vec<ServerSpec> {
    list.iter()
        .filter_map(|s| {
            Some(ServerSpec {
                id: s.get("id")?.as_str()?.to_owned(),
                host: s.get("host")?.as_str()?.to_owned(),
                pub_key: s.get("pubKey")?.as_str()?.to_owned(),
                country: s
                    .get("country")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                location: s
                    .get("location")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
        })
        .collect()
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

async fn connect_spec(
    wireproxy: &Path,
    tmp_dir: &Path,
    private_key: &str,
    address: &str,
    spec: &ServerSpec,
    epoch: u64,
) -> Result<(u16, String, Child, PathBuf), String> {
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
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(_)) = lines.next_line().await {}
        });
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(_)) = lines.next_line().await {}
        });
    }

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
            return Err(format!("wireproxy exited ({st})"));
        }
        if let Some(info) = trace_via_socks(port, 4000).await {
            let _ = std::fs::remove_file(&conf_path);
            return Ok((port, info.ip, child, conf_path));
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
    Err("handshake timeout".to_owned())
}

async fn probe_opencode(state: &StandaloneState, port: u16) -> (bool, bool, u64, String) {
    let started = Instant::now();
    let body = json!({
        "model": "deepseek-v4.1-flash-free",
        "messages": [{ "role": "user", "content": "Reply with just OK" }],
        "max_tokens": 64
    });
    let exit = Exit::Proxy {
        url: format!("socks5h://127.0.0.1:{port}"),
    };
    let send = state
        .providers
        .opencode
        .send_chat(exit, "cli", "polygate", BTreeMap::new(), body, now_ms());
    let res = tokio::time::timeout(Duration::from_secs(25), send).await;
    let (resp, prep, _) = match res {
        Ok(Ok(t)) => t,
        Ok(Err(code)) => {
            return (
                false,
                false,
                started.elapsed().as_millis() as u64,
                format!("HTTP {code}"),
            );
        }
        Err(_) => {
            return (
                false,
                false,
                started.elapsed().as_millis() as u64,
                "Timeout".to_owned(),
            );
        }
    };
    let status = resp.status().as_u16();
    if status != 200 {
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let limit = status == 429 && opencode_free_limit(&text);
        let note = if limit {
            "429 FreeUsageLimitError".to_owned()
        } else {
            format!("HTTP {status}")
        };
        return (false, limit, started.elapsed().as_millis() as u64, note);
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
                (true, false, ms, "OK".to_owned())
            } else {
                (false, false, ms, "Incomplete answer".to_owned())
            }
        }
        Err(_) => (false, false, ms, "Stream interrupted".to_owned()),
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

fn same_epoch(epoch: u64) -> bool {
    runtime()
        .lock()
        .ok()
        .is_some_and(|rt| rt.epoch == epoch && rt.running)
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

    stop_all_sync(&state.backend.state_dir);
    stop_sync();
    let epoch = {
        let mut rt = runtime().lock().map_err(|_| "lock_failed".to_owned())?;
        rt.epoch = rt.epoch.wrapping_add(1);
        rt.running = true;
        rt.phase = PoolPhase::Connecting;
        rt.size = size;
        rt.rotations = 0;
        rt.recovered = 0;
        rt.last_error.clear();
        rt.last_action = format!("Selecting {size} random Surfshark locations…");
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

    let tmp_dir = state.backend.state_dir.join("surfshark-oc-pool");
    tokio::spawn(async move {
        let mut all_specs = match load_server_specs(&state).await {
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
        shuffle_in_place(&mut all_specs);
        let initial: Vec<ServerSpec> = all_specs.iter().take(size).cloned().collect();
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            for spec in &initial {
                rt.nodes.insert(
                    spec.id.clone(),
                    PoolNode {
                        spec: spec.clone(),
                        port: 0,
                        exit_ip: String::new(),
                        role: NodeRole::Connecting,
                        latency_ms: 0,
                        reconnect_attempts: 0,
                        same_ip_count: 0,
                        failures: 0,
                        note: "Connecting…".to_owned(),
                        updated_at: now_ms(),
                        conf_path: PathBuf::new(),
                        child: None,
                    },
                );
            }
        }

        let conn_futs = initial.into_iter().map(|spec| {
            let (wp, td, pk, ad) = (wireproxy.clone(), tmp_dir.clone(), private_key.clone(), address.clone());
            async move {
                let res = connect_spec(&wp, &td, &pk, &ad, &spec, epoch).await;
                (spec, res)
            }
        });
        let connected: Vec<_> = stream::iter(conn_futs).buffer_unordered(10).collect().await;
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
                    Ok((port, ip, child, conf_path)) => {
                        if let Some(node) = rt.nodes.get_mut(&spec.id) {
                            node.port = port;
                            node.exit_ip = ip;
                            node.child = Some(child);
                            node.conf_path = conf_path;
                            node.role = NodeRole::Testing;
                            node.note = "Testing on OpenCode Free…".to_owned();
                            node.updated_at = now_ms();
                            probe_targets.push((spec.id, port));
                        }
                    }
                    Err(err) => {
                        if let Some(node) = rt.nodes.get_mut(&spec.id) {
                            node.role = NodeRole::Recycling;
                            node.note = format!("Connect failed ({err}) · retrying");
                            node.updated_at = now_ms();
                        }
                    }
                }
            }
            rt.last_action = format!(
                "Testing {} connected locations on OpenCode Free…",
                probe_targets.len()
            );
        }

        let probe_futs = probe_targets.into_iter().map(|(id, port)| {
            let st = state.clone();
            async move { (id, probe_opencode(&st, port).await) }
        });
        let probed: Vec<_> = stream::iter(probe_futs).buffered(4).collect().await;
        if !same_epoch(epoch) {
            return;
        }
        let now = now_ms();
        let mut ok_cnt = 0usize;
        if let Ok(mut rt) = runtime().lock()
            && rt.epoch == epoch
        {
            for (id, (ok, is_limit, ms, note)) in probed {
                if ok {
                    ok_cnt += 1;
                    insert_working_locked(&mut rt, &id, ms, false);
                } else {
                    let ip = demote_to_recycling_locked(
                        &mut rt,
                        &id,
                        &format!("{note} · queued for reconnect"),
                    );
                    if is_limit && let Some(ip) = ip.filter(|s| !s.is_empty()) {
                        mark_spent(&state.backend.state_dir, ROUTE_ID, &ip, SPENT_TTL_MS, now);
                    }
                }
            }
            rt.phase = PoolPhase::Running;
            rt.last_action = format!(
                "Initial scan done: {ok_cnt} working, {} in waiting pool",
                rt.standby.len()
            );
        }

        recycle_loop(state, wireproxy, tmp_dir, private_key, address, all_specs, epoch).await;
    });
    Ok(())
}

async fn recycle_loop(
    state: StandaloneState,
    wireproxy: PathBuf,
    tmp_dir: PathBuf,
    private_key: String,
    address: String,
    all_specs: Vec<ServerSpec>,
    epoch: u64,
) {
    loop {
        tokio::time::sleep(Duration::from_secs(4)).await;
        if !same_epoch(epoch) {
            break;
        }
        let batch: Vec<(ServerSpec, String, u32, u32, bool)> = {
            let Ok(mut rt) = runtime().lock() else {
                break;
            };
            if rt.epoch != epoch || !rt.running {
                break;
            }
            if let Some(act_id) = rt.active.clone()
                && let Some(node) = rt.nodes.get_mut(&act_id)
                && let Some(c) = node.child.as_mut()
                && matches!(c.try_wait(), Ok(Some(_)))
            {
                node.kill_and_clean();
                let _ = demote_to_recycling_locked(&mut rt, &act_id, "Tunnel exited · reconnecting");
            }
            let now = now_ms();
            rt.burned_regions.retain(|_, until| *until > now);
            let mut picks = Vec::new();
            let ids: Vec<String> = rt
                .nodes
                .values()
                .filter(|n| n.role == NodeRole::Recycling)
                .map(|n| n.spec.id.clone())
                .take(4)
                .collect();
            let mut freed_ports = Vec::new();
            for id in ids {
                if let Some(node) = rt.nodes.get_mut(&id) {
                    let old_ip = node.exit_ip.clone();
                    let swap = node.reconnect_attempts >= 2 || node.same_ip_count >= 2;
                    let old_port = node.port;
                    node.kill_and_clean();
                    if old_port > 0 {
                        freed_ports.push(old_port);
                    }
                    node.role = NodeRole::Connecting;
                    node.note = if swap {
                        "Swapping to a fresh region…".to_owned()
                    } else {
                        "Reconnecting for a new IP…".to_owned()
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
            for port in freed_ports {
                rt.used_ports.remove(&port);
            }
            picks
        };
        if batch.is_empty() {
            continue;
        }
        for (old_spec, old_ip, attempts, same_ip_cnt, swap) in batch {
            if !same_epoch(epoch) {
                return;
            }
            let target_spec = if swap {
                let Ok(mut rt) = runtime().lock() else {
                    return;
                };
                rt.burned_regions
                    .insert(old_spec.id.clone(), now_ms() + BURN_COOLDOWN_MS);
                let in_use: HashSet<String> = rt.nodes.keys().cloned().collect();
                let mut cands: Vec<ServerSpec> = all_specs
                    .iter()
                    .filter(|s| !in_use.contains(&s.id) && !rt.burned_regions.contains_key(&s.id))
                    .cloned()
                    .collect();
                if cands.is_empty() {
                    rt.burned_regions.clear();
                    cands = all_specs
                        .iter()
                        .filter(|s| !in_use.contains(&s.id))
                        .cloned()
                        .collect();
                }
                shuffle_in_place(&mut cands);
                if let Some(fresh) = cands.into_iter().next() {
                    rt.nodes.remove(&old_spec.id);
                    rt.nodes.insert(
                        fresh.id.clone(),
                        PoolNode {
                            spec: fresh.clone(),
                            port: 0,
                            exit_ip: String::new(),
                            role: NodeRole::Connecting,
                            latency_ms: 0,
                            reconnect_attempts: 0,
                            same_ip_count: 0,
                            failures: 0,
                            note: format!("Swapped from {} · connecting…", old_spec.id),
                            updated_at: now_ms(),
                            conf_path: PathBuf::new(),
                            child: None,
                        },
                    );
                    fresh
                } else {
                    old_spec.clone()
                }
            } else {
                tokio::time::sleep(Duration::from_millis(500)).await;
                old_spec.clone()
            };

            let conn = connect_spec(&wireproxy, &tmp_dir, &private_key, &address, &target_spec, epoch).await;
            if !same_epoch(epoch) {
                return;
            }
            let (port, new_ip, child, conf_path) = match conn {
                Ok(t) => t,
                Err(err) => {
                    if let Ok(mut rt) = runtime().lock()
                        && let Some(node) = rt.nodes.get_mut(&target_spec.id)
                    {
                        node.role = NodeRole::Recycling;
                        node.reconnect_attempts = attempts.saturating_add(1);
                        node.note = format!("Reconnect failed ({err})");
                        node.updated_at = now_ms();
                    }
                    continue;
                }
            };
            let is_same_ip = !swap && !old_ip.is_empty() && new_ip == old_ip;
            if let Ok(mut rt) = runtime().lock() {
                if rt.epoch != epoch {
                    let mut tmp_c = child;
                    let _ = tmp_c.start_kill();
                    let _ = std::fs::remove_file(&conf_path);
                    rt.used_ports.remove(&port);
                    return;
                }
                if let Some(node) = rt.nodes.get_mut(&target_spec.id) {
                    node.port = port;
                    node.exit_ip = new_ip.clone();
                    node.child = Some(child);
                    node.conf_path = conf_path;
                    node.updated_at = now_ms();
                    if is_same_ip {
                        node.role = NodeRole::Recycling;
                        node.same_ip_count = same_ip_cnt.saturating_add(1);
                        node.reconnect_attempts = attempts.saturating_add(1);
                        node.note = "Reconnect kept same IP · retrying".to_owned();
                    } else {
                        node.role = NodeRole::Testing;
                        node.note = "Testing new IP on OpenCode Free…".to_owned();
                    }
                }
            }
            if is_same_ip {
                continue;
            }
            let (ok, is_limit, ms, note) = probe_opencode(&state, port).await;
            if !same_epoch(epoch) {
                return;
            }
            let now = now_ms();
            if ok {
                clear_scope_mark(&state.backend.state_dir, ROUTE_ID, &new_ip, ExitScope::OpenCode);
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                {
                    insert_working_locked(&mut rt, &target_spec.id, ms, true);
                }
            } else {
                if is_limit {
                    mark_spent(&state.backend.state_dir, ROUTE_ID, &new_ip, SPENT_TTL_MS, now);
                }
                if let Ok(mut rt) = runtime().lock()
                    && rt.epoch == epoch
                    && let Some(node) = rt.nodes.get_mut(&target_spec.id)
                {
                    node.role = NodeRole::Recycling;
                    node.reconnect_attempts = if swap { 1 } else { attempts.saturating_add(1) };
                    node.note = format!("{note} · will swap/retry");
                    node.updated_at = now;
                }
            }
        }
    }
}
