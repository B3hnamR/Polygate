//! Unit tests for Psiphon OpenCode Auto-Pool.
use super::*;
use super::super::native_psiphon;
use super::super::native_route_dispatch_tests::VPN_TEST_LOCK;
use crate::gateway::native_vpn_common::spent_until_for;

fn make_spec(id: &str) -> RegionSpec {
    RegionSpec {
        id: id.into(),
        country: deck::country_name(id).to_owned(),
    }
}

fn test_node(id: &str, port: u16, ip: &str, role: NodeRole, latency_ms: u64) -> PoolNode {
    PoolNode {
        spec: make_spec(id),
        port,
        exit_ip: ip.into(),
        location: id.into(),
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
        work_dir: PathBuf::new(),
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
        rt.size = 12;
        rt.rotations = 0;
        rt.nodes
            .insert("US".into(), test_node("US", 47751, "1.1.1.1", NodeRole::Testing, 0));
        rt.nodes
            .insert("DE".into(), test_node("DE", 47752, "2.2.2.2", NodeRole::Testing, 0));
        rt.nodes
            .insert("NL".into(), test_node("NL", 47753, "3.3.3.3", NodeRole::Testing, 0));
        rt.nodes
            .insert("GB".into(), test_node("GB", 47754, "4.4.4.4", NodeRole::Recycling, 0));
        insert_working_locked(&mut rt, "US", 1200, false);
        insert_working_locked(&mut rt, "DE", 1800, false);
        insert_working_locked(&mut rt, "NL", 600, false);
        assert_eq!(rt.active.as_deref(), Some("US"));
        assert_eq!(rt.standby.front().map(String::as_str), Some("NL"));
        assert_eq!(rt.standby.back().map(String::as_str), Some("DE"));
    }

    assert_eq!(ready_count(ExitScope::OpenCode), 3);
    assert_eq!(
        pick_exit(&HashSet::new(), ExitScope::OpenCode)
            .unwrap()
            .region,
        "US"
    );
    rotate_active_now().unwrap();
    // Fastest standby (NL, 600ms) is promoted first.
    assert_eq!(
        pick_exit(&HashSet::new(), ExitScope::OpenCode)
            .unwrap()
            .region,
        "NL"
    );
    assert_eq!(ready_count(ExitScope::OpenCode), 2);

    record_failed("NL");
    assert_eq!(ready_count(ExitScope::OpenCode), 2);
    record_failed("NL");
    assert_eq!(
        pick_exit(&HashSet::new(), ExitScope::OpenCode)
            .unwrap()
            .region,
        "DE"
    );
    assert_eq!(ready_count(ExitScope::OpenCode), 1);

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("vault.key"), vec![7u8; 32]).unwrap();
    crate::storage::save_settings(dir.path(), json!({ "providers": [], "psiphon": {} })).unwrap();
    let now = now_ms();
    record_spent(dir.path(), "DE", SPENT_TTL_MS, now);
    assert_eq!(ready_count(ExitScope::OpenCode), 0);
    {
        let rt = runtime().lock().unwrap();
        assert!(rt.burned_subnets.contains_key("2.2.2"));
        assert_eq!(rt.nodes.get("DE").unwrap().reconnect_attempts, 1);
    }
    let saved = crate::storage::load_settings(dir.path()).unwrap();
    assert!(spent_until_for(&saved, "psiphon", "2.2.2.2", now) > now);
    stop_sync();
}

#[test]
fn region_deck_full_catalog_traversal_and_wrap() {
    let catalog: Vec<RegionSpec> = ["BE", "CA", "DE", "FR", "NL"]
        .into_iter()
        .map(make_spec)
        .collect();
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
        in_use.insert(spec.id.clone());
        seen.insert(spec.id);
    }
    assert_eq!(seen.len(), 5);
    assert_eq!(d.tried_count(), 5);

    in_use.remove("BE");
    let (next, wrapped) = d.draw_next(&in_use, &burned, 100);
    assert!(wrapped);
    assert_eq!(d.round(), 2);
    assert_eq!(next.unwrap().id, "BE");
}

#[test]
fn target_slots_capped_to_catalog_len() {
    let catalog: Vec<RegionSpec> = ["US", "DE", "NL"].into_iter().map(make_spec).collect();
    let deck = RegionDeck::new(catalog);
    assert_eq!(deck.total_catalog(), 3);
    assert_eq!(deck.total_catalog().min(25), 3);
    assert_eq!(
        worker::load_region_specs(&json!({ "psiphon": { "available": ["us", "DE", "bad", "us"] } }))
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        vec!["DE", "US"]
    );
    assert_eq!(
        worker::load_region_specs(&json!({ "psiphon": {} })).len(),
        native_psiphon::PSIPHON_KNOWN.len()
    );
}

#[test]
fn subnet_dedup_and_burned_tracking() {
    assert_eq!(subnet_24("185.193.125.10"), Some("185.193.125".to_owned()));
    assert_eq!(subnet_24("not-an-ip"), None);
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    let mut rt = runtime().lock().unwrap();
    rt.running = true;
    rt.nodes
        .insert("NL".into(), test_node("NL", 47751, "10.0.1.5", NodeRole::Testing, 0));
    rt.nodes
        .insert("DE".into(), test_node("DE", 47752, "10.0.2.9", NodeRole::Testing, 0));
    insert_working_locked(&mut rt, "NL", 400, false);
    insert_working_locked(&mut rt, "DE", 600, false);
    let subs = working_subnets_locked(&rt, None);
    assert!(subs.contains("10.0.1"));
    assert!(subs.contains("10.0.2"));
    assert!(!working_subnets_locked(&rt, Some("NL")).contains("10.0.1"));
    drop(rt);
    stop_sync();
}

#[test]
fn summarize_failures_and_initial_zero_backoff() {
    use deck::{ProbeOutcome, should_backoff_on_initial_zero, summarize_failures};
    let limits = vec![
        ProbeOutcome::IpLimit { note: "429".into() },
        ProbeOutcome::IpLimit { note: "429".into() },
        ProbeOutcome::IpLimit { note: "429".into() },
        ProbeOutcome::IpLimit { note: "429".into() },
    ];
    assert!(!should_backoff_on_initial_zero(&limits));
    assert_eq!(summarize_failures(limits.iter()), "4× 429 limit");

    let outages = vec![
        ProbeOutcome::Transient { status: 0, note: "Timeout".into() },
        ProbeOutcome::Transient { status: 503, note: "HTTP 503".into() },
        ProbeOutcome::Transient { status: 503, note: "HTTP 503".into() },
        ProbeOutcome::Transient { status: 503, note: "HTTP 503".into() },
    ];
    assert!(should_backoff_on_initial_zero(&outages));
    assert_eq!(
        summarize_failures(outages.iter()),
        "3× HTTP 503, 1× Timeout"
    );
}

#[test]
fn clean_refusal_rotates_active_to_back_of_bench_without_killing_tunnel() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.nodes
            .insert("US".into(), test_node("US", 47751, "1.1.1.1", NodeRole::Testing, 0));
        rt.nodes
            .insert("NL".into(), test_node("NL", 47752, "2.2.2.2", NodeRole::Testing, 0));
        rt.nodes
            .insert("DE".into(), test_node("DE", 47753, "3.3.3.3", NodeRole::Testing, 0));
        insert_working_locked(&mut rt, "US", 500, false);
        insert_working_locked(&mut rt, "NL", 700, false);
        insert_working_locked(&mut rt, "DE", 900, false);
    }

    let msg = rotate::rotate_clean_refusal_inner("US").unwrap();
    assert!(msg.contains("US"));
    let rt = runtime().lock().unwrap();
    assert_eq!(rt.active.as_deref(), Some("NL"));
    assert_eq!(rt.standby.front().map(String::as_str), Some("DE"));
    assert_eq!(rt.standby.back().map(String::as_str), Some("US"));
    assert_eq!(rt.nodes.get("US").unwrap().port, 47751);
    assert_eq!(rt.nodes.get("US").unwrap().role, NodeRole::Standby);
    drop(rt);
    stop_sync();
}

#[test]
fn in_flight_lease_keeps_draining_exit_alive_until_dropped() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.nodes
            .insert("US".into(), test_node("US", 47751, "1.1.1.1", NodeRole::Active, 300));
        rt.active = Some("US".into());
    }
    let lease = lease_exit("US", 47751).expect("lease acquired");
    {
        let mut rt = runtime().lock().unwrap();
        assert_eq!(rt.nodes.get("US").unwrap().leases.count(), 1);
        assert_eq!(worker::park_recycling_locked(&mut rt), 0);
        rt.nodes.get_mut("US").unwrap().role = NodeRole::Recycling;
        rt.nodes.get_mut("US").unwrap().drain_until = now_ms() + 60_000;
        assert_eq!(worker::park_recycling_locked(&mut rt), 0);
        rt.nodes.get_mut("US").unwrap().drain_until = now_ms().saturating_sub(1);
        assert_eq!(worker::park_recycling_locked(&mut rt), 0);
    }
    drop(lease);
    {
        let mut rt = runtime().lock().unwrap();
        assert_eq!(rt.nodes.get("US").unwrap().leases.count(), 0);
        assert_eq!(worker::park_recycling_locked(&mut rt), 1);
        assert!(!rt.nodes.contains_key("US"));
    }
    stop_sync();
}

#[test]
fn old_stream_cannot_release_a_restarted_regions_lease() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    let acquire = || {
        stop_sync();
        runtime().lock().unwrap().nodes.insert(
            "JP".into(), test_node("JP", 47751, "192.0.2.1", NodeRole::Active, 100),
        );
        lease_exit("JP", 47751).unwrap()
    };
    let old = acquire();
    let current = acquire();
    drop(old);
    assert_eq!(runtime().lock().unwrap().nodes["JP"].leases.count(), 1);
    drop(current);
    assert_eq!(runtime().lock().unwrap().nodes["JP"].leases.count(), 0);
    stop_sync();
}

#[test]
fn native_psiphon_delegates_to_auto_pool_when_active() {
    let _guard = VPN_TEST_LOCK.blocking_lock();
    stop_sync();
    native_psiphon::clear_test_instances();
    let settings = json!({ "psiphon": { "enabled": true, "regions": ["JP"] } });

    {
        let mut rt = runtime().lock().unwrap();
        rt.running = true;
        rt.phase = PoolPhase::Running;
        rt.nodes
            .insert("NL".into(), test_node("NL", 47759, "9.9.9.9", NodeRole::Testing, 0));
        insert_working_locked(&mut rt, "NL", 450, false);
    }

    assert_eq!(native_psiphon::live_count(), 1);
    assert_eq!(native_psiphon::ready_count(&settings, ExitScope::OpenCode), 1);
    let pick = native_psiphon::pick_exit(&settings, &HashSet::new(), ExitScope::OpenCode).unwrap();
    assert_eq!(pick.region, "NL");
    assert_eq!(pick.port, 47759);
    assert_eq!(native_psiphon::live_count_for(ExitScope::Kilo), 0);
    native_psiphon::set_test_instances(vec![("JP".into(), 47760, "192.0.2.1".into())]);
    let proxies = crate::gateway::proxy_pool::ProxyPool::default();
    let (_, manual_exit) = crate::gateway::native_exit_resolver::resolve_manual_exit(
        &settings, Some("psiphon"), &proxies, 0,
    ).unwrap();
    assert!(matches!(manual_exit, crate::gateway::compatible_exit::Exit::Proxy {url} if url.ends_with(":47760")));
    for scope in [ExitScope::Kilo, ExitScope::Other] {
        let manual = native_psiphon::pick_exit(&settings, &HashSet::new(), scope).unwrap();
        assert_eq!(manual.region, "JP");
        assert_eq!(native_psiphon::regions_for(scope)[0].1, 47760);
        assert_eq!(native_psiphon::ready_count(&settings, scope), 1);
    }
    native_psiphon::clear_test_instances();
    assert_eq!(
        native_psiphon::ready_regions_with_info(),
        vec![("NL".to_owned(), 47759, "9.9.9.9".to_owned())]
    );
    assert!(
        native_psiphon::unavailable_reason(&settings, ExitScope::OpenCode)
            .contains("Psiphon")
    );
    let st = native_psiphon::status(&settings);
    assert_eq!(st["autoPool"]["running"], true);
    assert_eq!(st["autoPool"]["active"], 1);

    stop_sync();
    assert_eq!(native_psiphon::live_count(), 0);
    assert!(native_psiphon::status(&settings)["autoPool"].is_null());
}

async fn make_test_state(settings: Value) -> (StandaloneState, tempfile::TempDir) {
    use crate::gateway::dashboard_auth::LoginGate;
    use crate::gateway::http::Backend;
    use crate::gateway::mcp_hub::McpHub;
    use crate::gateway::model_registry::ModelRegistry;
    use crate::gateway::native_diagnostics::EventLogbook;
    use crate::gateway::native_metrics::MetricsStore;
    use crate::gateway::native_notifications::Notifier;
    use crate::gateway::native_relay::RelayPool;
    use crate::gateway::native_captcha_cards::CaptchaCardHub;
    use crate::gateway::native_zai_generator::ZaiGeneratorHub;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::proxy_pool::ProxyPool;
    use crate::gateway::route_selector::RouteSelector;
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x55u8; 32]).unwrap();
    crate::storage::save_settings(&state_dir, settings).unwrap();
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "tok".into(),
            state_dir,
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        },
        session_key: [0x22u8; 32],
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models: Arc::new(ModelRegistry::default()),
        selector: Arc::new(RouteSelector::default()),
        providers: Arc::new(ProviderRegistry::default()),
        mcp: Arc::new(McpHub::default()),
        events: EventLogbook::default(),
        metrics: MetricsStore::default(),
        notifier: Notifier::default(),
        proxies: ProxyPool::default(),
        relays: RelayPool::default(),
        captcha_cards: CaptchaCardHub::default(),
        zai_generator: ZaiGeneratorHub::default(),
        keys: Default::default(),
    };
    (state, dir)
}

#[tokio::test]
async fn status_and_toggle_http_routes_validate_and_persist() {
    let _guard = VPN_TEST_LOCK.lock().await;
    stop_sync();
    let (st, _tmp) = make_test_state(json!({
        "enabled": true,
        "routeId": "direct",
        "providers": [],
        "psiphon": { "enabled": true, "regions": ["DE"] }
    }))
    .await;

    let resp = try_handle(
        &st,
        &Method::GET,
        "/admin/psiphon/opencode-pool/status",
        Body::empty(),
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let doc: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(doc["enabled"], false);
    assert_eq!(doc["running"], false);
    assert_eq!(doc["size"], DEFAULT_POOL_SIZE);
    assert_eq!(doc["standbyTarget"], DEFAULT_STANDBY_TARGET);

    // Disable with custom size/standbyTarget persists clamped values.
    let resp = try_handle(
        &st,
        &Method::POST,
        "/admin/psiphon/opencode-pool/toggle",
        Body::from(r#"{"enabled":false,"size":99,"standbyTarget":1}"#),
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let saved = crate::storage::load_settings(&st.backend.state_dir).unwrap();
    assert_eq!(saved["psiphonOpencodePool"]["enabled"], false);
    assert_eq!(saved["psiphonOpencodePool"]["size"], MAX_POOL_SIZE);
    assert_eq!(
        saved["psiphonOpencodePool"]["standbyTarget"],
        MIN_STANDBY_TARGET
    );

    // A missing vault must never be reported as a successful update.
    let mut broken = st.clone();
    broken.backend.state_dir = st.backend.state_dir.join("missing");
    let failed = try_handle(
        &broken, &Method::POST, "/admin/psiphon/opencode-pool/toggle",
        Body::from(r#"{"enabled":false}"#),
    ).await.unwrap();
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // Rotate/retry while stopped return 409 Conflict.
    for path in [
        "/admin/psiphon/opencode-pool/rotate",
        "/admin/psiphon/opencode-pool/retry",
    ] {
        let r = try_handle(&st, &Method::POST, path, Body::empty())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT);
    }

    stop_sync();
}

#[tokio::test]
async fn account_probes_do_not_fall_back_to_direct_on_missing_exit() {
    use crate::gateway::{native_deepai_app, native_provider_snapshots};
    let (state, _tmp) = make_test_state(json!({
        "providers": [], "routes": [],
        "deepai": {"routeId": "missing"},
        "freebuff": {"routeId": "missing"}
    })).await;
    assert!(native_provider_snapshots::probe_freebuff_accounts(&state, None, 0).await.is_err());
    assert_eq!(
        native_deepai_app::probe_accounts(&state, None, 0).await.status(),
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );
}
