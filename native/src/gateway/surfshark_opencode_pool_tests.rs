//! Unit tests for Surfshark OpenCode Auto-Pool v2.
use super::*;

static TEST_LOCK: Mutex<()> = Mutex::new(());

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
    }
}

#[test]
fn active_standby_latency_sort_and_strict_opencode_pick() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.size = 20;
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
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
