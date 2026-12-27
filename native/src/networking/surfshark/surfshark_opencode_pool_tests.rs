//! Unit tests for Surfshark OpenCode Auto-Pool v2.
use super::*;

use super::super::native_route_dispatch_tests::VPN_TEST_LOCK;

fn make_spec(id: &str) -> ServerSpec {
    ServerSpec {
        id: id.into(),
        host: format!("{id}.prod.surfshark.com"),
        pub_key: "AAAA".into(),
        country: "Test".into(),
        location: id.into(),
    }
}

fn test_node(id: &str, port: u16, ip: &str, role: NodeRole, latency_ms: u64) -> PoolNode {
    PoolNode {
        spec: make_spec(id),
        port,
        exit_ip: ip.into(),
        subnet: subnet_24(ip).unwrap_or_default(),
        role,
        latency_ms,
        verified_at: 100,
        drain_until: 0,
        reconnect_attempts: 0,
        same_ip_count: 0,
        failures: 0,
        note: String::new(),
        updated_at: 0,
        conf_path: PathBuf::new(),
        child: None,
        stderr: None,
        leases: Default::default(),
    }
}

#[test]
fn active_standby_latency_sort_and_strict_opencode_pick() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.size = 20;
        rt.rotations = 0;
        rt.nodes.insert("r1".into(), test_node("r1", 47601, "1.1.1.1", NodeRole::Testing, 0));
        rt.nodes.insert("r2".into(), test_node("r2", 47602, "2.2.2.2", NodeRole::Testing, 0));
        rt.nodes.insert("r3".into(), test_node("r3", 47603, "3.3.3.3", NodeRole::Testing, 0));
        rt.nodes.insert("r4".into(), test_node("r4", 47604, "4.4.4.4", NodeRole::Recycling, 0));
        insert_working_locked(&mut rt, "r1", 1200, false);
        insert_working_locked(&mut rt, "r2", 1800, false);
        insert_working_locked(&mut rt, "r3", 600, false);
        assert_eq!(rt.active.as_deref(), Some("r1"));
        assert_eq!(rt.standby.front().map(String::as_str), Some("r3"));
        assert_eq!(rt.standby.back().map(String::as_str), Some("r2"));
    }

    assert_eq!(ready_count(ExitScope::OpenCode), 3);
    assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().region, "r1");
    rotate_active_now().unwrap();
    // Fastest standby (r3, 600ms) is promoted first.
    assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().region, "r3");
    assert_eq!(ready_count(ExitScope::OpenCode), 2);

    record_failed("r3");
    assert_eq!(ready_count(ExitScope::OpenCode), 2);
    record_failed("r3");
    assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().region, "r2");
    assert_eq!(ready_count(ExitScope::OpenCode), 1);

    let dir = std::env::temp_dir().join(format!("pg_pool_test_{}", now_ms()));
    let _ = std::fs::create_dir_all(&dir);
    record_spent(&dir, "r2", SPENT_TTL_MS, 5_000);
    assert_eq!(ready_count(ExitScope::OpenCode), 0);
    {
        let rt = runtime().lock().unwrap();
        assert!(rt.burned_subnets.contains_key("2.2.2"));
        assert_eq!(rt.nodes.get("r2").unwrap().reconnect_attempts, 1);
    }
    let _ = std::fs::remove_dir_all(&dir);
    stop_sync();
}

#[test]
fn region_deck_full_catalog_traversal_and_wrap() {
    let catalog: Vec<ServerSpec> = (0..5).map(|i| make_spec(&format!("r{i}"))).collect();
    let mut d = RegionDeck::new(catalog);
    let init = d.draw_initial(2);
    assert_eq!(init.len(), 2);
    assert_eq!(d.tried_count(), 2);
    assert_eq!(d.round(), 1);
    let mut in_use: HashSet<String> = init.iter().map(|s| s.id.clone()).collect();
    let burned = HashMap::new();
    let mut seen: HashSet<String> = in_use.clone();

    for _ in 0..3 {
        let (next, wrapped) = d.draw_next(&in_use, &burned, 100);
        assert!(!wrapped);
        let spec = next.unwrap();
        assert!(seen.insert(spec.id.clone()));
        in_use.insert(spec.id);
    }
    assert_eq!(seen.len(), 5);
    assert_eq!(d.tried_count(), 5);
    // Free one region and draw again -> wraps into round 2.
    let freed = in_use.iter().next().unwrap().clone();
    in_use.remove(&freed);
    let (next, wrapped) = d.draw_next(&in_use, &burned, 100);
    assert!(wrapped);
    assert_eq!(d.round(), 2);
    assert_eq!(next.unwrap().id, freed);
}

#[test]
fn subnet_dedup_and_burned_tracking() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    assert_eq!(subnet_24("185.153.151.42").as_deref(), Some("185.153.151"));
    assert_eq!(subnet_24(" 10.20.30.40 ").as_deref(), Some("10.20.30"));
    assert_eq!(subnet_24("::1"), None);
    assert_eq!(subnet_24(""), None);

    let mut rt = runtime().lock().unwrap();
    rt.nodes.insert("a".into(), test_node("a", 47601, "10.0.1.5", NodeRole::Active, 500));
    rt.nodes.insert("b".into(), test_node("b", 47602, "10.0.2.9", NodeRole::Standby, 700));
    rt.active = Some("a".into());
    rt.standby.push_back("b".into());
    let subs = working_subnets_locked(&rt, None);
    assert!(subs.contains("10.0.1"));
    assert!(subs.contains("10.0.2"));
    let subs_excl = working_subnets_locked(&rt, Some("b"));
    assert!(subs_excl.contains("10.0.1"));
    assert!(!subs_excl.contains("10.0.2"));
    drop(rt);
    stop_sync();
}

#[test]
fn backoff_escalation_and_probe_model_selection() {
    let mut bo = BackoffState::default();
    assert!(!bo.is_active(100));
    assert_eq!(bo.trigger("r1".into(), true, 1_000), 30_000);
    assert!(bo.is_active(10_000));
    assert_eq!(bo.remaining_ms(11_000), 20_000);
    assert_eq!(bo.trigger("r2".into(), true, 1_000), 120_000);
    assert_eq!(bo.trigger("r3".into(), true, 1_000), 300_000);
    assert_eq!(bo.trigger("r4".into(), true, 1_000), 600_000);
    assert_eq!(bo.trigger("r5".into(), true, 1_000), 600_000);
    bo.reset();
    assert!(!bo.is_active(1_000));
    assert_eq!(bo.step, 0);

    let models = vec!["alpha-free".to_owned(), PREFERRED_PROBE_MODEL.to_owned(), "beta-free".to_owned()];
    assert_eq!(deck::pick_probe_model(&models, &[]), PREFERRED_PROBE_MODEL);
    assert_eq!(deck::pick_probe_model(&models, &[PREFERRED_PROBE_MODEL.to_owned()]), "alpha-free");
    assert_eq!(deck::pick_alternate_model(&models, PREFERRED_PROBE_MODEL).as_deref(), Some("alpha-free"));
    assert_eq!(deck::pick_alternate_model(&[PREFERRED_PROBE_MODEL.to_owned()], PREFERRED_PROBE_MODEL), None);
}

#[test]
fn cfg_clamping_and_header_summary() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    assert!(header_summary().is_none());
    assert_eq!(cfg_size(&json!({ "surfsharkOpencodePool": { "size": 99 } })), MAX_POOL_SIZE);
    assert_eq!(cfg_size(&json!({ "surfsharkOpencodePool": { "size": 1 } })), MIN_POOL_SIZE);
    assert_eq!(cfg_standby_target(&json!({})), DEFAULT_STANDBY_TARGET);
    assert_eq!(cfg_standby_target(&json!({ "surfsharkOpencodePool": { "standbyTarget": 1 } })), MIN_STANDBY_TARGET);
    assert_eq!(cfg_standby_target(&json!({ "surfsharkOpencodePool": { "standbyTarget": 50 } })), MAX_STANDBY_TARGET);
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::StandbyFull;
        rt.active = Some("r1".into());
        rt.standby.push_back("r2".into());
        rt.standby_target = 8;
    }
    let hs = header_summary().unwrap();
    assert_eq!(hs["phase"], "standby_full");
    assert_eq!(hs["active"], 1);
    assert_eq!(hs["standby"], 1);
    assert_eq!(hs["standbyTarget"], 8);
    stop_sync();
}

#[tokio::test]
async fn kill_untracked_locked_releases_port_without_deadlock() {
    let _guard = VPN_TEST_LOCK.lock().await;
    stop_sync();
    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("dummy.conf");
    std::fs::write(&conf, "test").unwrap();
    let child = tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "sleep" })
        .args(if cfg!(windows) { vec!["/c", "ping -n 10 127.0.0.1 >nul"] } else { vec!["10"] })
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut rt = runtime().lock().unwrap();
        rt.used_ports.insert(47699);
        worker::kill_untracked_locked(&mut rt, child, conf.clone(), 47699);
        assert!(!rt.used_ports.contains(&47699));
    }
    assert!(!conf.exists());
    stop_sync();
}

#[test]
fn consecutive_sweep_misses_resets_on_working_insert() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.consecutive_sweep_misses = SWEEP_DIAGNOSE_AFTER;
        rt.nodes.insert("r1".into(), test_node("r1", 47601, "9.9.9.9", NodeRole::Testing, 0));
        insert_working_locked(&mut rt, "r1", 800, true);
        assert_eq!(rt.consecutive_sweep_misses, 0);
        rt.consecutive_sweep_misses = 5;
    }
    stop_sync();
    assert_eq!(runtime().lock().unwrap().consecutive_sweep_misses, 0);
}

#[tokio::test]
async fn demoted_live_active_sets_drain_grace_and_skips_park() {
    let _guard = VPN_TEST_LOCK.lock().await;
    stop_sync();
    let child = tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "sleep" })
        .args(if cfg!(windows) { vec!["/c", "ping -n 10 127.0.0.1 >nul"] } else { vec!["10"] })
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        let mut active = test_node("r1", 47601, "1.1.1.1", NodeRole::Active, 500);
        active.child = Some(child);
        rt.nodes.insert("r1".into(), active);
        rt.nodes.insert("r2".into(), test_node("r2", 47602, "2.2.2.2", NodeRole::Standby, 700));
        rt.active = Some("r1".into());
        rt.standby.push_back("r2".into());
        rt.used_ports.insert(47601);
        rt.used_ports.insert(47602);
    }

    rotate_active_now().unwrap();
    let now = now_ms();
    assert_eq!(pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap().region, "r2");
    {
        let mut rt = runtime().lock().unwrap();
        assert!(rt.nodes.get("r1").unwrap().drain_until > now);
        assert_eq!(worker::park_recycling_locked(&mut rt), 0);
        assert!(rt.nodes.contains_key("r1"));
        // Expire drain grace -> parks cleanly.
        rt.nodes.get_mut("r1").unwrap().drain_until = 0;
        assert_eq!(worker::park_recycling_locked(&mut rt), 1);
        assert!(!rt.nodes.contains_key("r1"));
        assert!(!rt.used_ports.contains(&47601));
    }
    stop_sync();
}

#[test]
fn initial_backoff_only_on_all_transient_and_failure_summary() {
    use deck::{ProbeOutcome, should_backoff_on_initial_zero, summarize_failures};

    let all_limits: Vec<ProbeOutcome> = (0..20)
        .map(|_| ProbeOutcome::IpLimit {
            note: "429 FreeUsageLimitError".to_owned(),
        })
        .collect();
    assert!(!should_backoff_on_initial_zero(&all_limits));
    assert_eq!(summarize_failures(all_limits.iter()), "20× 429 limit");

    let mixed = vec![
        ProbeOutcome::IpLimit {
            note: "429 FreeUsageLimitError".to_owned(),
        },
        ProbeOutcome::IpLimit {
            note: "429 FreeUsageLimitError".to_owned(),
        },
        ProbeOutcome::IpLimit {
            note: "429 FreeUsageLimitError".to_owned(),
        },
        ProbeOutcome::Transient {
            status: 0,
            note: "Timeout".to_owned(),
        },
        ProbeOutcome::Transient {
            status: 0,
            note: "Timeout".to_owned(),
        },
    ];
    assert!(!should_backoff_on_initial_zero(&mixed));
    assert_eq!(
        summarize_failures(mixed.iter()),
        "3× 429 limit, 2× Timeout"
    );

    let three_transient: Vec<ProbeOutcome> = (0..3)
        .map(|_| ProbeOutcome::Transient {
            status: 502,
            note: "HTTP 502".to_owned(),
        })
        .collect();
    assert!(!should_backoff_on_initial_zero(&three_transient));

    let four_transient: Vec<ProbeOutcome> = (0..4)
        .map(|_| ProbeOutcome::Transient {
            status: 503,
            note: "HTTP 503".to_owned(),
        })
        .collect();
    assert!(should_backoff_on_initial_zero(&four_transient));
    assert_eq!(summarize_failures(four_transient.iter()), "4× HTTP 503");
}

#[tokio::test]
async fn demote_non_active_kills_tunnel_immediately() {
    let _guard = VPN_TEST_LOCK.lock().await;
    stop_sync();
    let spawn_dummy = || {
        tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "sleep" })
            .args(if cfg!(windows) {
                vec!["/c", "ping -n 10 127.0.0.1 >nul"]
            } else {
                vec!["10"]
            })
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut rt = runtime().lock().unwrap();
    rt.running = true;
    let mut active = test_node("a1", 47601, "1.1.1.1", NodeRole::Active, 500);
    active.child = Some(spawn_dummy());
    let mut testing = test_node("t1", 47602, "2.2.2.2", NodeRole::Testing, 0);
    testing.child = Some(spawn_dummy());
    let mut standby = test_node("s1", 47603, "3.3.3.3", NodeRole::Standby, 700);
    standby.child = Some(spawn_dummy());
    rt.nodes.insert("a1".into(), active);
    rt.nodes.insert("t1".into(), testing);
    rt.nodes.insert("s1".into(), standby);
    rt.active = Some("a1".into());
    rt.standby.push_back("s1".into());
    rt.used_ports.insert(47601);
    rt.used_ports.insert(47602);
    rt.used_ports.insert(47603);

    // Non-active Testing & Standby demotions must kill child & release port immediately.
    assert_eq!(
        demote_to_recycling_locked(&mut rt, "t1", "429").as_deref(),
        Some("2.2.2.2")
    );
    assert_eq!(rt.nodes.get("t1").unwrap().port, 0);
    assert!(rt.nodes.get("t1").unwrap().child.is_none());
    assert!(!rt.used_ports.contains(&47602));

    assert_eq!(
        demote_to_recycling_locked(&mut rt, "s1", "stale").as_deref(),
        Some("3.3.3.3")
    );
    assert_eq!(rt.nodes.get("s1").unwrap().port, 0);
    assert!(rt.nodes.get("s1").unwrap().child.is_none());
    assert!(!rt.used_ports.contains(&47603));

    // Active demotion still retains its 60s drain grace.
    let now = now_ms();
    assert_eq!(
        demote_to_recycling_locked(&mut rt, "a1", "rotate").as_deref(),
        Some("1.1.1.1")
    );
    assert!(rt.nodes.get("a1").unwrap().drain_until > now);
    assert_eq!(rt.nodes.get("a1").unwrap().port, 47601);
    assert!(rt.nodes.get("a1").unwrap().child.is_some());
    assert!(rt.used_ports.contains(&47601));
    drop(rt);
    stop_sync();
}

#[tokio::test]
async fn long_chat_session_simulation_with_failover_and_drain() {
    let _guard = VPN_TEST_LOCK.lock().await;
    stop_sync();
    let dir = tempfile::tempdir().unwrap();
    let spawn_dummy = || {
        tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "sleep" })
            .args(if cfg!(windows) {
                vec!["/c", "ping -n 15 127.0.0.1 >nul"]
            } else {
                vec!["15"]
            })
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.rotations = 0;
        let mut r1 = test_node("r1", 47601, "10.1.0.1", NodeRole::Active, 500);
        r1.child = Some(spawn_dummy());
        let mut r2 = test_node("r2", 47602, "10.2.0.1", NodeRole::Standby, 600);
        r2.child = Some(spawn_dummy());
        let mut r3 = test_node("r3", 47603, "10.3.0.1", NodeRole::Standby, 900);
        r3.child = Some(spawn_dummy());
        let mut r4 = test_node("r4", 47604, "10.4.0.1", NodeRole::Standby, 1400);
        r4.child = Some(spawn_dummy());
        rt.nodes.insert("r1".into(), r1);
        rt.nodes.insert("r2".into(), r2);
        rt.nodes.insert("r3".into(), r3);
        rt.nodes.insert("r4".into(), r4);
        rt.active = Some("r1".into());
        rt.standby.extend(["r2".to_owned(), "r3".to_owned(), "r4".to_owned()]);
        rt.used_ports.extend([47601, 47602, 47603, 47604]);
    }

    // Turns 1..=5 succeed on r1.
    for _ in 1..=5 {
        let p = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
        assert_eq!(p.region, "r1");
        record_ok(&p.region);
    }

    // Turn 6 hits 429 on r1 while a 2nd concurrent session is mid-stream -> promotes r2, keeps r1 draining.
    record_spent(dir.path(), "r1", SPENT_TTL_MS, now_ms());
    {
        let mut rt = runtime().lock().unwrap();
        let now = now_ms();
        assert!(rt.burned_subnets.contains_key("10.1.0"));
        assert!(rt.nodes.get("r1").unwrap().drain_until > now);
        assert_eq!(worker::park_recycling_locked(&mut rt), 0);
        assert!(rt.nodes.contains_key("r1"));
    }
    let p6 = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
    assert_eq!(p6.region, "r2");
    record_ok(&p6.region);

    // Turns 7..=11 succeed on r2.
    for _ in 7..=11 {
        let p = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
        assert_eq!(p.region, "r2");
        record_ok(&p.region);
    }

    // Turn 12 hits 2 consecutive errors on r2 -> promotes r3.
    record_failed("r2");
    record_failed("r2");
    for _ in 12..=15 {
        let p = pick_exit(&HashSet::new(), ExitScope::OpenCode).unwrap();
        assert_eq!(p.region, "r3");
        record_ok(&p.region);
    }

    assert_eq!(ready_count(ExitScope::OpenCode), 2);
    {
        let mut rt = runtime().lock().unwrap();
        assert_eq!(rt.rotations, 2);
        // Expire drain grace on r1 -> parks cleanly.
        rt.nodes.get_mut("r1").unwrap().drain_until = 0;
        assert_eq!(worker::park_recycling_locked(&mut rt), 1);
        assert!(!rt.nodes.contains_key("r1"));
    }
    stop_sync();
    assert_eq!(runtime().lock().unwrap().connect_fail_streak, 0);
}

#[tokio::test]
#[ignore = "live Surfshark + OpenCode diagnostic; reads %LOCALAPPDATA%\\Polygate-v2\\state read-only"]
async fn live_diagnose_surfshark_auto_pool() {
    let _guard = VPN_TEST_LOCK.lock().await;
    use crate::gateway::dashboard_auth::LoginGate;
    use crate::gateway::http::Backend;
    use crate::gateway::mcp_hub::McpHub;
    use crate::gateway::model_registry::ModelRegistry;
    use crate::gateway::native_diagnostics::EventLogbook;
    use crate::gateway::native_notifications::Notifier;
    use crate::gateway::native_relay::RelayPool;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::proxy_pool::ProxyPool;
    use crate::gateway::route_selector::RouteSelector;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA missing");
    let src_dir = PathBuf::from(local).join("Polygate-v2").join("state");
    let src_settings = crate::storage::load_settings(&src_dir).expect("failed to load user settings");
    let ss = src_settings.get("surfshark").cloned().expect("missing surfshark settings");
    let priv_key = ss.get("privateKey").and_then(Value::as_str).unwrap_or("");
    assert!(!priv_key.is_empty(), "surfshark.privateKey is empty");
    let server_cnt = ss.get("servers").and_then(Value::as_array).map_or(0, Vec::len);
    println!("Loaded user surfshark config (read-only): servers={server_cnt}");

    let tmp = tempfile::tempdir().unwrap();
    let state_dir = tmp.path().join("state");
    let _ = std::fs::create_dir_all(&state_dir);
    std::fs::write(state_dir.join("vault.key"), [0x55u8; 32]).unwrap();
    let mut ss_obj = ss.as_object().cloned().unwrap_or_default();
    ss_obj.insert("enabled".into(), json!(true));
    crate::storage::save_settings(
        &state_dir,
        json!({
            "enabled": true,
            "routeId": "surfshark",
            "providers": [{ "id": "opencode", "kind": "opencode", "enabled": true }],
            "keys": [],
            "routes": [{ "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true }],
            "surfshark": Value::Object(ss_obj),
            "surfsharkOpencodePool": { "enabled": true, "size": 20, "standbyTarget": 8 }
        }),
    )
    .unwrap();

    let src_identity = src_dir.join("opencode-identity.json");
    let dst_identity = state_dir.join("opencode-identity.json");
    let cache_file = if src_identity.is_file() {
        let _ = std::fs::copy(&src_identity, &dst_identity);
        println!("Copied opencode-identity.json (read-only) to temp state_dir");
        Some(dst_identity)
    } else {
        println!("No opencode-identity.json found in user state_dir; using defaults");
        None
    };

    let oc_cfg = crate::gateway::opencode_service::ServiceConfig {
        cache_file,
        ..Default::default()
    };
    let providers = Arc::new(ProviderRegistry::new(oc_cfg));
    println!(
        "Loaded OpenCode active_free_models: {:?}",
        providers.opencode.active_free_models()
    );
    let models = Arc::new(ModelRegistry::default());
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
        session_key: [0x11u8; 32],
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models,
        selector: Arc::new(RouteSelector::default()),
        providers: providers.clone(),
        mcp: Arc::new(McpHub::default()),
        events: EventLogbook::default(),
        metrics: crate::gateway::native_metrics::MetricsStore::default(),
        notifier: Notifier::default(),
        proxies: ProxyPool::default(),
        relays: RelayPool::default(),
        captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
        zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
        keys: Default::default(),
    };

    // Probe Exit::Direct once for comparison before starting Auto-Pool.
    for model in ["deepseek-v4.1-flash-free", "big-pickle"] {
        let mut hdrs = std::collections::BTreeMap::new();
        hdrs.insert("x-session-id".to_owned(), format!("ss-direct-{}-{}", model, now_ms()));
        let body = json!({
            "model": model,
            "messages": [{ "role": "user", "content": "Reply with just OK" }],
            "max_tokens": 64
        });
        let started_d = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(20),
            state.providers.opencode.send_chat(
                crate::gateway::compatible_exit::Exit::Direct {},
                "cli",
                "polygate",
                hdrs,
                body,
                now_ms(),
            ),
        )
        .await;
        match res {
            Ok(Ok((resp, _, _))) => {
                let st_code = resp.status().as_u16();
                if st_code == 200 {
                    println!("DIRECT [{model}]: HTTP 200 in {}ms", started_d.elapsed().as_millis());
                } else {
                    let bytes = axum::body::to_bytes(resp.into_body(), 4096)
                        .await
                        .unwrap_or_default();
                    let text = String::from_utf8_lossy(&bytes);
                    let snip: String = text.chars().take(200).collect();
                    println!("DIRECT [{model}]: HTTP {st_code} in {}ms body={snip}", started_d.elapsed().as_millis());
                }
            }
            Ok(Err(code)) => println!("DIRECT [{model}]: send_chat err={code}"),
            Err(_) => println!("DIRECT [{model}]: timeout"),
        }
    }

    start_background(state.clone()).expect("start_background failed");
    let started = Instant::now();
    for tick in 1..=19 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let cur = crate::storage::load_settings(&state_dir).unwrap_or(json!({}));
        let st = status(&cur);
        let phase = st["phase"].as_str().unwrap_or("");
        let tried = st["deck"]["tried"].as_u64().unwrap_or(0);
        let total = st["deck"]["total"].as_u64().unwrap_or(0);
        let burned = st["burnedSubnets"].as_u64().unwrap_or(0);
        let act = st["counts"]["active"].as_u64().unwrap_or(0);
        let wait = st["counts"]["standby"].as_u64().unwrap_or(0);
        let conn = st["counts"]["connecting"].as_u64().unwrap_or(0);
        let test_n = st["counts"]["testing"].as_u64().unwrap_or(0);
        let rec = st["counts"]["recycling"].as_u64().unwrap_or(0);
        let live_wp = live_count();
        let cf_streak = runtime().lock().ok().map_or(0, |rt| rt.connect_fail_streak);
        let last_action = st["lastAction"].as_str().unwrap_or("");
        let bo_reason = st["backoffReason"].as_str().unwrap_or("");
        println!(
            "[{:>3}s t={tick:>2}] phase={phase} tried={tried}/{total} burned={burned} live_wp={live_wp} cf_streak={cf_streak} active={act} standby={wait} conn={conn} test={test_n} rec={rec} | action={last_action} | bo={bo_reason}",
            started.elapsed().as_secs()
        );
        if let Some(arr) = st["recycling"].as_array()
            && !arr.is_empty()
        {
            let mut hs_to = 0usize;
            let mut lim429 = 0usize;
            let mut other = 0usize;
            let mut sample = Vec::new();
            for n in arr {
                let note = n["note"].as_str().unwrap_or("");
                if note.contains("handshake timeout") {
                    hs_to += 1;
                } else if note.contains("429") {
                    lim429 += 1;
                } else {
                    other += 1;
                }
                if sample.len() < 3 {
                    sample.push(format!("{}:{}", n["region"].as_str().unwrap_or(""), note));
                }
            }
            println!("   recycling breakdown: handshake_timeout={hs_to} 429={lim429} other={other} | sample={sample:?}");
        }
        if let Some(pick) = pick_exit(&HashSet::new(), ExitScope::OpenCode) {
            let model = st["probeModel"]
                .as_str()
                .unwrap_or("deepseek-v4.1-flash-free")
                .to_owned();
            println!(
                "   >>> ACTIVE FOUND: {} ({}) port={} -> running 10-turn chat simulation",
                pick.region, pick.exit_ip, pick.port
            );
            let mut messages: Vec<Value> = Vec::new();
            let sid = format!("ss-long-chat-{}", now_ms());
            for turn in 1..=10 {
                if turn == 5 && ready_count(ExitScope::OpenCode) >= 2 {
                    let _ = rotate_active_now();
                    println!("   >>> FORCED ROTATE at turn 5");
                }
                let Some(cur_pick) = pick_exit(&HashSet::new(), ExitScope::OpenCode) else {
                    println!("   >>> TURN {turn}/10: NO READY EXIT");
                    break;
                };
                messages.push(json!({ "role": "user", "content": format!("Turn {turn}: Reply with just OK-{turn}") }));
                let body = json!({ "model": model, "messages": messages, "max_tokens": 64 });
                let mut hdrs = std::collections::BTreeMap::new();
                hdrs.insert("x-session-id".to_owned(), sid.clone());
                let t0 = Instant::now();
                let res = tokio::time::timeout(
                    Duration::from_secs(25),
                    state.providers.opencode.send_chat(
                        crate::gateway::compatible_exit::Exit::Proxy {
                            url: format!("socks5h://127.0.0.1:{}", cur_pick.port),
                        },
                        "cli",
                        "polygate",
                        hdrs,
                        body,
                        now_ms(),
                    ),
                )
                .await;
                match res {
                    Ok(Ok((resp, _, _))) => {
                        let code = resp.status().as_u16();
                        println!(
                            "   >>> TURN {turn:>2}/10 via {} ({}): HTTP {code} ({}ms)",
                            cur_pick.region,
                            cur_pick.exit_ip,
                            t0.elapsed().as_millis()
                        );
                        messages.push(json!({ "role": "assistant", "content": format!("OK-{turn}") }));
                    }
                    Ok(Err(e)) => println!("   >>> TURN {turn:>2}/10 err={e}"),
                    Err(_) => println!("   >>> TURN {turn:>2}/10 timeout"),
                }
            }
            break;
        }
    }
    stop_sync();
    println!("Stopped Auto-Pool cleanly.");

}

#[test]
fn clean_refusal_rotates_active_to_bench_back_without_killing_tunnel() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    {
        runtime().lock().unwrap().rotations = 0;
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.size = 20;
        rt.nodes.insert("r1".into(), test_node("r1", 47601, "1.1.1.1", NodeRole::Testing, 0));
        rt.nodes.insert("r2".into(), test_node("r2", 47602, "2.2.2.2", NodeRole::Testing, 0));
        rt.nodes.insert("r3".into(), test_node("r3", 47603, "3.3.3.3", NodeRole::Testing, 0));
        insert_working_locked(&mut rt, "r1", 1200, false);
        insert_working_locked(&mut rt, "r2", 1800, false);
        insert_working_locked(&mut rt, "r3", 600, false);
        assert_eq!(rt.active.as_deref(), Some("r1"));
        assert_eq!(rt.standby.front().map(String::as_str), Some("r3"));
    }
    assert!(rotate::rotate_clean_refusal_inner("r1").is_some());
    {
        let rt = runtime().lock().unwrap();
        assert_eq!(rt.active.as_deref(), Some("r3"));
        assert_eq!(rt.standby.back().map(String::as_str), Some("r1"));
        assert_eq!(rt.nodes["r1"].role, NodeRole::Standby);
        assert_eq!(rt.nodes["r1"].port, 47601);
        assert_eq!(rt.rotations, 1);
    }
    stop_sync();
}

#[test]
fn providers_use_manual_surfshark_and_respect_their_own_limits() {
    use crate::gateway::native_surfshark as manual;
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    manual::set_test_instances(vec![("de-fra".into(), 41001, "192.0.2.1".into())]);
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.nodes.insert("de-fra".into(), test_node("de-fra", 47601, "192.0.2.2", NodeRole::Testing, 0));
        insert_working_locked(&mut rt, "de-fra", 100, false);
    }
    let settings = json!({"surfshark":{"enabled":true, "regions":["de-fra"],
        "kiloSpent":{"192.0.2.1":now_ms()+60_000}}});
    let port = |scope| manual::pick_exit(&settings, &HashSet::new(), scope).map(|p| p.port);
    assert_eq!(port(ExitScope::OpenCode), Some(47601));
    assert_eq!(port(ExitScope::Other), Some(41001));
    assert_eq!(port(ExitScope::Kilo), None);
    assert_eq!(manual::ready_count(&settings, ExitScope::Kilo), 0);
    assert_eq!(manual::regions_for(ExitScope::Other)[0].1, 41001);
    stop_sync();
    assert_eq!(port(ExitScope::Other), Some(41001));
    manual::clear_test_instances();
}
