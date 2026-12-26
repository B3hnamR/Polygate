//! Unit tests + `#[ignore]` live end-to-end test for Multi-IP Tor OpenCode Auto-Pool.
use super::*;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_node(id: &str, seq: u64, port: u16, ip: &str, role: TorNodeRole, latency_ms: u64) -> TorCircuitNode {
    TorCircuitNode {
        id: id.into(),
        circuit_seq: seq,
        socks_port: port,
        exit_ip: ip.into(),
        subnet: subnet_24(ip).unwrap_or_default(),
        loc: "T1".into(),
        colo: "FRA".into(),
        role,
        latency_ms,
        verified_at: 100,
        drain_until: 0,
        failures: 0,
        note: String::new(),
        updated_at: 0,
    }
}

#[test]
fn active_standby_latency_sort_and_strict_opencode_pick() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = TorPoolPhase::Running;
        rt.nodes.insert("c1".into(), test_node("c1", 1, 19050, "1.1.1.1", TorNodeRole::Testing, 0));
        rt.nodes.insert("c2".into(), test_node("c2", 2, 19050, "2.2.2.2", TorNodeRole::Testing, 0));
        rt.nodes.insert("c3".into(), test_node("c3", 3, 19050, "3.3.3.3", TorNodeRole::Testing, 0));
        rt.nodes.insert("c4".into(), test_node("c4", 4, 19050, "4.4.4.4", TorNodeRole::Recycling, 0));
        insert_working_locked(&mut rt, "c1", 1200, false);
        insert_working_locked(&mut rt, "c2", 1800, false);
        insert_working_locked(&mut rt, "c3", 600, false);
        assert_eq!(rt.active.as_deref(), Some("c1"));
        assert_eq!(rt.standby.front().map(String::as_str), Some("c3"));
        assert_eq!(rt.standby.back().map(String::as_str), Some("c2"));
    }

    assert_eq!(ready_count(ExitScope::OpenCode), 3);
    let p1 = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
    assert_eq!(p1.slot_id, "c1");
    assert!(p1.socks_url.starts_with("socks5h://pgpool1:x@127.0.0.1:19050"));

    rotate_active_now().unwrap();
    assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().slot_id, "c3");
    assert_eq!(ready_count(ExitScope::OpenCode), 2);

    record_failed("c3");
    assert_eq!(ready_count(ExitScope::OpenCode), 2);
    record_failed("c3");
    assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().slot_id, "c2");
    assert_eq!(ready_count(ExitScope::OpenCode), 1);
    stop_sync();
}

#[test]
fn subnet_dedup_and_failure_summary_and_outage_only_backoff() {
    assert_eq!(subnet_24("185.220.101.42").as_deref(), Some("185.220.101"));
    assert_eq!(subnet_24("::1"), None);

    let limits: Vec<TorProbeOutcome> = (0..12)
        .map(|_| TorProbeOutcome::IpLimit { note: "429".into() })
        .collect();
    assert!(!should_backoff_on_initial_zero(&limits));
    assert_eq!(summarize_failures(limits.iter()), "12× 429 limit");

    let mixed = vec![
        TorProbeOutcome::IpLimit { note: "429".into() },
        TorProbeOutcome::IpLimit { note: "429".into() },
        TorProbeOutcome::IpLimit { note: "429".into() },
        TorProbeOutcome::Transient { status: 0, note: "Timeout".into() },
    ];
    assert!(!should_backoff_on_initial_zero(&mixed));
    assert_eq!(summarize_failures(mixed.iter()), "3× 429 limit, 1× Timeout");

    let outage: Vec<TorProbeOutcome> = (0..4)
        .map(|_| TorProbeOutcome::Transient { status: 503, note: "HTTP 503".into() })
        .collect();
    assert!(should_backoff_on_initial_zero(&outage));
    assert_eq!(summarize_failures(outage.iter()), "4× HTTP 503");
}

#[test]
fn demoted_live_active_retains_drain_grace_while_non_active_clears() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    let mut rt = runtime().lock().unwrap();
    rt.running = true;
    rt.nodes.insert("c1".into(), test_node("c1", 1, 19050, "10.1.0.1", TorNodeRole::Active, 500));
    rt.nodes.insert("c2".into(), test_node("c2", 2, 19050, "10.2.0.1", TorNodeRole::Standby, 700));
    rt.active = Some("c1".into());
    rt.standby.push_back("c2".into());

    assert_eq!(demote_to_recycling_locked(&mut rt, "c2", "429").as_deref(), Some("10.2.0.1"));
    assert_eq!(rt.nodes.get("c2").unwrap().socks_port, 0);
    assert_eq!(rt.nodes.get("c2").unwrap().drain_until, 0);

    let now = now_ms();
    assert_eq!(demote_to_recycling_locked(&mut rt, "c1", "rotate").as_deref(), Some("10.1.0.1"));
    assert!(rt.nodes.get("c1").unwrap().drain_until > now);
    assert_eq!(rt.nodes.get("c1").unwrap().socks_port, 19050);
    drop(rt);
    stop_sync();
}

#[test]
fn long_chat_session_simulation_with_failover_and_drain() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    let dir = tempfile::tempdir().unwrap();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = TorPoolPhase::Running;
        rt.rotations = 0;
        rt.nodes.insert("c1".into(), test_node("c1", 1, 19050, "10.1.0.1", TorNodeRole::Active, 500));
        rt.nodes.insert("c2".into(), test_node("c2", 2, 19050, "10.2.0.1", TorNodeRole::Standby, 600));
        rt.nodes.insert("c3".into(), test_node("c3", 3, 19050, "10.3.0.1", TorNodeRole::Standby, 900));
        rt.nodes.insert("c4".into(), test_node("c4", 4, 19050, "10.4.0.1", TorNodeRole::Standby, 1400));
        rt.active = Some("c1".into());
        rt.standby.extend(["c2".to_owned(), "c3".to_owned(), "c4".to_owned()]);
    }

    for _ in 1..=5 {
        let p = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
        assert_eq!(p.slot_id, "c1");
        record_ok(&p.slot_id);
    }

    record_spent(dir.path(), "c1", now_ms());
    {
        let rt = runtime().lock().unwrap();
        assert!(rt.burned_ips.contains("10.1.0.1"));
        assert!(rt.burned_subnets.contains_key("10.1.0"));
        assert!(rt.nodes.get("c1").unwrap().drain_until > now_ms());
    }
    for _ in 6..=11 {
        let p = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
        assert_eq!(p.slot_id, "c2");
        record_ok(&p.slot_id);
    }

    record_failed("c2");
    record_failed("c2");
    for _ in 12..=15 {
        let p = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
        assert_eq!(p.slot_id, "c3");
        record_ok(&p.slot_id);
    }

    assert_eq!(ready_count(ExitScope::OpenCode), 2);
    assert_eq!(runtime().lock().unwrap().rotations, 2);
    stop_sync();
    assert_eq!(live_count(), 0);
}

#[test]
fn cfg_clamping_and_header_summary() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    assert!(header_summary().is_none());
    assert_eq!(cfg_size(&json!({ "torOpencodePool": { "size": 99 } })), MAX_POOL_SIZE);
    assert_eq!(cfg_size(&json!({ "torOpencodePool": { "size": 1 } })), MIN_POOL_SIZE);
    assert_eq!(cfg_standby_target(&json!({})), DEFAULT_STANDBY_TARGET);
    assert_eq!(cfg_standby_target(&json!({ "torOpencodePool": { "standbyTarget": 1 } })), MIN_STANDBY_TARGET);
    assert_eq!(cfg_standby_target(&json!({ "torOpencodePool": { "standbyTarget": 50 } })), MAX_STANDBY_TARGET);
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = TorPoolPhase::StandbyFull;
        rt.active = Some("c1".into());
        rt.standby.push_back("c2".into());
        rt.standby_target = 6;
    }
    let hs = header_summary().unwrap();
    assert_eq!(hs["phase"], "standby_full");
    assert_eq!(hs["active"], 1);
    assert_eq!(hs["standby"], 1);
    assert_eq!(hs["standbyTarget"], 6);
    stop_sync();
}

#[tokio::test]
#[ignore = "live Tor Multi-IP Pool E2E; reads %LOCALAPPDATA%\\Polygate-v2\\state read-only"]
async fn live_tor_opencode_pool_e2e() {
    use crate::gateway::agent_journal::AgentJournal;
    use crate::gateway::dashboard_auth::LoginGate;
    use crate::gateway::http::Backend;
    use crate::gateway::mcp_hub::McpHub;
    use crate::gateway::model_registry::ModelRegistry;
    use crate::gateway::native_diagnostics::EventLogbook;
    use crate::gateway::native_notifications::Notifier;
    use crate::gateway::native_relay::RelayPool;
    use crate::gateway::opencode_service::ServiceConfig;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::proxy_pool::ProxyPool;
    use crate::gateway::route_selector::RouteSelector;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA missing");
    let src_dir = PathBuf::from(local).join("Polygate-v2").join("state");
    let tor_exe = native_tor::find_tor(None, &src_dir).expect("tor.exe not found");

    let tmp = tempfile::tempdir().unwrap();
    let state_dir = tmp.path().join("state");
    let tor_data = state_dir.join("tor").join("data");
    std::fs::create_dir_all(&tor_data).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x55u8; 32]).unwrap();
    let src_tor_data = src_dir.join("tor").join("data");
    for fname in ["cached-certs", "cached-microdesc-consensus", "cached-microdescs", "cached-microdescs.new"] {
        let s = src_tor_data.join(fname);
        if s.is_file() {
            let _ = std::fs::copy(&s, tor_data.join(fname));
        }
    }
    let src_id = src_dir.join("opencode-identity.json");
    let dst_id = state_dir.join("opencode-identity.json");
    let cache_file = src_id.is_file().then(|| {
        let _ = std::fs::copy(&src_id, &dst_id);
        dst_id
    });

    crate::storage::save_settings(
        &state_dir,
        json!({
            "enabled": true,
            "routeId": "tor",
            "providers": [{ "id": "opencode", "kind": "opencode", "enabled": true }],
            "keys": [],
            "routes": [{ "id": "tor", "kind": "proxy", "url": "tor://local", "enabled": true }],
            "tor": { "helperPath": tor_exe.to_string_lossy(), "socksPort": 19250, "controlPort": 19251 },
            "torOpencodePool": { "enabled": true, "size": 12, "standbyTarget": 6 }
        }),
    )
    .unwrap();

    let providers = Arc::new(ProviderRegistry::new(ServiceConfig {
        cache_file,
        ..Default::default()
    }));
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "tok".into(),
            state_dir: state_dir.clone(),
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        },
        session_key: [0x22u8; 32],
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models: Arc::new(ModelRegistry::default()),
        selector: Arc::new(RouteSelector::default()),
        providers,
        mcp: Arc::new(McpHub::default()),
        agent: Arc::new(Mutex::new(AgentJournal::open(&tmp.path().join("agent")).unwrap())),
        events: EventLogbook::default(),
        metrics: crate::gateway::native_metrics::MetricsStore::default(),
        notifier: Notifier::default(),
        proxies: ProxyPool::default(),
        relays: RelayPool::default(),
        captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
        zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
        keys: Default::default(),
    };

    worker::start_background(state.clone()).expect("start_background failed");
    let started = Instant::now();
    for tick in 1..=10 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let cur = crate::storage::load_settings(&state_dir).unwrap_or(json!({}));
        let st = status(&state_dir, &cur);
        println!(
            "[{:>2}s t={tick:>2}] phase={} tried={} burned={} excluded={} active={} standby={} | action={} | bo={}",
            started.elapsed().as_secs(),
            st["phase"].as_str().unwrap_or(""),
            st["triedCircuits"].as_u64().unwrap_or(0),
            st["burnedSubnets"].as_u64().unwrap_or(0),
            st["excludedExits"].as_u64().unwrap_or(0),
            st["counts"]["active"].as_u64().unwrap_or(0),
            st["counts"]["standby"].as_u64().unwrap_or(0),
            st["lastAction"].as_str().unwrap_or(""),
            st["backoffReason"].as_str().unwrap_or("")
        );
        if let Some(pick) = pick_exit(&HashSet::new(), ExitScope::OpenCode) {
            let model = st["probeModel"].as_str().unwrap_or("deepseek-v4.1-flash-free").to_owned();
            println!("   >>> ACTIVE TOR CIRCUIT: {} ({}) -> running 5-turn chat", pick.slot_id, pick.exit_ip);
            for turn in 1..=5 {
                if turn == 3 && ready_count(ExitScope::OpenCode) >= 2 {
                    let _ = rotate_active_now();
                    println!("   >>> FORCED ROTATE at turn 3");
                }
                if let Some(p) = pick_exit(&HashSet::new(), ExitScope::OpenCode) {
                    let res = worker::probe_opencode(&state, &p.socks_url, &model).await;
                    println!("   >>> TURN {turn}/5 via {} ({}): {res:?}", p.slot_id, p.exit_ip);
                }
            }
            break;
        }
    }
    stop_sync();
    native_tor::stop_all_sync();
    assert_eq!(live_count(), 0);
    println!("Stopped Tor Multi-IP pool & daemon cleanly.");
}

#[test]
fn clean_refusal_soft_rotates_active_and_keeps_live_circuit() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = TorPoolPhase::Running;
        rt.rotations = 0;
        rt.nodes.insert("c1".into(), test_node("c1", 1, 19050, "1.1.1.1", TorNodeRole::Testing, 0));
        rt.nodes.insert("c2".into(), test_node("c2", 2, 19050, "2.2.2.2", TorNodeRole::Testing, 0));
        rt.nodes.insert("c3".into(), test_node("c3", 3, 19050, "3.3.3.3", TorNodeRole::Testing, 0));
        insert_working_locked(&mut rt, "c1", 1200, false);
        insert_working_locked(&mut rt, "c2", 1800, false);
        insert_working_locked(&mut rt, "c3", 600, false);
        assert_eq!(rt.active.as_deref(), Some("c1"));
        assert_eq!(rt.standby.front().map(String::as_str), Some("c3"));
    }
    record_clean_refusal("c1");
    {
        let rt = runtime().lock().unwrap();
        assert_eq!(rt.active.as_deref(), Some("c3"));
        assert_eq!(rt.standby.back().map(String::as_str), Some("c1"));
        assert_eq!(rt.nodes["c1"].role, TorNodeRole::Standby);
        assert_eq!(rt.nodes["c1"].socks_port, 19050);
        assert_eq!(rt.nodes["c1"].drain_until, 0);
        assert_eq!(rt.rotations, 1);
    }
    stop_sync();
}

#[test]
fn stream_failure_immediately_replaces_tor_circuit() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = TorPoolPhase::Running;
        rt.rotations = 0;
        rt.nodes.insert("c1".into(), test_node("c1", 1, 19050, "1.1.1.1", TorNodeRole::Testing, 0));
        rt.nodes.insert("c2".into(), test_node("c2", 2, 19050, "2.2.2.2", TorNodeRole::Testing, 0));
        insert_working_locked(&mut rt, "c1", 1200, false);
        insert_working_locked(&mut rt, "c2", 800, false);
        assert_eq!(rt.active.as_deref(), Some("c1"));
    }
    record_stream_failure("c1");
    {
        let rt = runtime().lock().unwrap();
        assert_eq!(rt.active.as_deref(), Some("c2"));
        assert_eq!(rt.nodes["c1"].role, TorNodeRole::Recycling);
        assert!(rt.nodes["c1"].drain_until > 0);
        assert_eq!(rt.nodes["c1"].socks_port, 19050);
        assert_eq!(rt.rotations, 1);
    }
    stop_sync();
}
