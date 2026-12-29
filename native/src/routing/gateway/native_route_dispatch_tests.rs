//! Unit & loopback integration tests for `native_route_dispatch`,
//! `native_surfshark` multi-location failover, and clean upstream error formatting.
use super::dashboard_auth::LoginGate;
use super::http::Backend;
use super::mcp_hub::McpHub;
use super::model_registry::{ModelRecord, ModelRegistry};
use super::native_captcha_cards::CaptchaCardHub;
use super::native_diagnostics::EventLogbook;
use super::native_metrics::MetricsStore;
use super::native_notifications::Notifier;
use super::native_relay::RelayPool;
use super::native_route_dispatch::{
    RouteSendOutcome, format_upstream_error, plan_routes_for_provider, send_on_route,
};
use super::native_server::StandaloneState;
use super::native_surfshark;
use super::native_vpn_common::{ExitScope, now_ms, spent_until_for};
use super::native_zai_generator::ZaiGeneratorHub;
use super::provider_registry::ProviderRegistry;
use super::proxy_pool::ProxyPool;
use super::route_selector::RouteSelector;
use axum::{Router, http::StatusCode, response::IntoResponse, routing::post};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub(super) static VPN_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct SurfsharkCleanup;
impl Drop for SurfsharkCleanup {
    fn drop(&mut self) {
        native_surfshark::clear_test_instances();
    }
}

async fn make_test_state(settings: serde_json::Value) -> (StandaloneState, tempfile::TempDir) {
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
            client: super::gateway_client().unwrap(),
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

async fn spawn_socks5_forwarder(target_port: u16) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                if client.read_exact(&mut greeting).await.is_err() || greeting[0] != 5 {
                    return;
                }
                let mut methods = vec![0u8; greeting[1] as usize];
                if client.read_exact(&mut methods).await.is_err() {
                    return;
                }
                if client.write_all(&[5, 0]).await.is_err() {
                    return;
                }
                let mut head = [0u8; 4];
                if client.read_exact(&mut head).await.is_err() || head[1] != 1 {
                    return;
                }
                match head[3] {
                    1 => {
                        let mut addr = [0u8; 4];
                        if client.read_exact(&mut addr).await.is_err() {
                            return;
                        }
                    }
                    3 => {
                        let mut len = [0u8; 1];
                        if client.read_exact(&mut len).await.is_err() {
                            return;
                        }
                        let mut domain = vec![0u8; len[0] as usize];
                        if client.read_exact(&mut domain).await.is_err() {
                            return;
                        }
                    }
                    4 => {
                        let mut addr = [0u8; 16];
                        if client.read_exact(&mut addr).await.is_err() {
                            return;
                        }
                    }
                    _ => return,
                }
                let mut dport = [0u8; 2];
                if client.read_exact(&mut dport).await.is_err() {
                    return;
                }
                let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", target_port)).await else {
                    let _ = client
                        .write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                };
                if client
                    .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    port
}

async fn spawn_mock_opencode(limited: bool, hits: Arc<AtomicUsize>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new().route(
        "/chat/completions",
        post(move || {
            let hits = hits.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                if limited {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("content-type", "application/json")],
                        r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached. Free models work in OpenCode (https://opencode.ai); subscribe to OpenCode Go to keep going: https://opencode.ai/go"}}"#,
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    )
                        .into_response()
                }
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    port
}

#[test]
fn format_upstream_error_parses_long_opencode_free_limit_json_without_truncation() {
    let raw = r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached. Free models work in OpenCode (https://opencode.ai); subscribe to OpenCode Go to keep going: https://opencode.ai/go?utm_source=gateway&utm_medium=refusal&utm_campaign=free-limit"}}"#;
    let formatted = format_upstream_error("opencode/deepseek-v4.1-flash-free", 429, raw);
    assert!(!formatted.contains('{'));
    assert!(!formatted.contains('}'));
    assert!(!formatted.contains("opencode.ai/go"));
    assert!(!formatted.contains("utm_source"));
    assert!(formatted.contains("OpenCode Free usage limit reached"));

    let truncated = &raw[..160];
    let from_cut = format_upstream_error("opencode/deepseek-v4.1-flash-free", 429, truncated);
    assert!(!from_cut.contains('{'));
    assert!(!from_cut.contains("opencode.ai/go"));
    assert!(from_cut.contains("OpenCode Free usage limit reached"));
}

#[test]
fn plan_routes_never_leaks_to_direct_when_only_surfshark_is_disconnected_even_with_backups_on() {
    let _g = VPN_TEST_LOCK.blocking_lock();
    let _cleanup = SurfsharkCleanup;
    let now = now_ms();
    let settings = json!({
        "routeId": "direct",
        "exhaustedFailover": true,
        "allowDirect": true,
        "routes": [
            { "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true },
            { "id": "direct", "kind": "direct", "enabled": true }
        ],
        "surfshark": {
            "enabled": true,
            "mode": "spread",
            "skip": true,
            "regions": ["de-ber", "de-fra"]
        }
    });
    let cursor = AtomicUsize::new(0);
    let only_sf_with_backups = json!({ "routes": { "ids": ["surfshark"], "backups": true } });
    let err = plan_routes_for_provider(&settings, &only_sf_with_backups, "free", now, &cursor)
        .unwrap_err();
    assert!(err.contains("Surfshark is not connected"), "unexpected err: {err}");
}

async fn spawn_mock_opencode_canary_clean(hits: Arc<AtomicUsize>, canaries: Arc<AtomicUsize>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new().route(
        "/chat/completions",
        post(move |body: axum::body::Bytes| {
            let hits = hits.clone();
            let canaries = canaries.clone();
            async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("Reply with OK.") {
                    canaries.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        "data: {\"id\":\"k\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    )
                        .into_response()
                } else {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("content-type", "application/json")],
                        r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached. Free models work in OpenCode (https://opencode.ai); subscribe to OpenCode Go to keep going: https://opencode.ai/go"}}"#,
                    )
                        .into_response()
                }
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    port
}

#[tokio::test]
async fn surfshark_clean_canary_does_not_mark_locations_spent_and_caps_retries() {
    let _g = VPN_TEST_LOCK.lock().await;
    let _cleanup = SurfsharkCleanup;
    let mut hits = Vec::new();
    let mut canaries = Vec::new();
    let mut instances = Vec::new();
    let mut regions = Vec::new();
    for i in 1..=5 {
        let h = Arc::new(AtomicUsize::new(0));
        let c = Arc::new(AtomicUsize::new(0));
        let sp = spawn_socks5_forwarder(spawn_mock_opencode_canary_clean(h.clone(), c.clone()).await).await;
        let reg = format!("de-t{i}");
        instances.push((reg.clone(), sp, format!("10.20.30.{i}")));
        regions.push(reg);
        hits.push(h);
        canaries.push(c);
    }
    native_surfshark::set_test_instances(instances);
    let settings = json!({
        "enabled": true,
        "routeId": "surfshark",
        "routes": [{ "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true }],
        "providers": [{ "id": "opencode", "kind": "opencode", "baseUrl": "http://127.0.0.1:9", "enabled": true }],
        "surfshark": {
            "enabled": true,
            "mode": "spread",
            "skip": true,
            "renew": false,
            "regions": regions
        }
    });
    let (state, _dir) = make_test_state(settings.clone()).await;
    let model = ModelRecord {
        id: "opencode/deepseek-v4.1-flash-free".into(),
        upstream_id: "deepseek-v4.1-flash-free".into(),
        provider_id: "opencode".into(),
        api: "openai/chat".into(),
        ..ModelRecord::default()
    };
    // The loopback server speaks OpenAI chat. Keep OpenCode exit scope in send_on_route.
    let config = json!({ "id": "opencode", "kind": "openai", "baseUrl": "http://127.0.0.1:9" });
    let chat = json!({ "model": model.id, "messages": [{ "role": "user", "content": "big prompt" }], "stream": true });
    let now = now_ms();
    let outcome = send_on_route(
        &state,
        &settings,
        &model,
        &config,
        "opencode",
        "surfshark",
        &chat,
        Duration::from_secs(10),
        now,
        &BTreeMap::new(),
        None,
    )
    .await;
    match outcome {
        RouteSendOutcome::Refused {
            status,
            message,
            exhausted,
            ..
        } => {
            assert_eq!(status, 429);
            assert!(!exhausted);
            assert!(message.contains("is working (a small check passed)"), "unexpected: {message}");
        }
        RouteSendOutcome::Stream { .. } => panic!("expected refusal"),
        RouteSendOutcome::RelayError { message, .. } | RouteSendOutcome::Failed { message, .. } => panic!("unexpected failure: {message}"),
    }
    let total_hits: usize = hits.iter().map(|h| h.load(Ordering::SeqCst)).sum();
    let total_canaries: usize = canaries.iter().map(|c| c.load(Ordering::SeqCst)).sum();
    assert_eq!(total_hits, 2, "should cap clean-refusal retries at 1 initial + 1 retry");
    assert_eq!(total_canaries, 2);
    let saved = crate::storage::load_settings(&state.backend.state_dir).unwrap();
    for i in 1..=5 {
        assert_eq!(spent_until_for(&saved, "surfshark", &format!("10.20.30.{i}"), now), 0);
    }
}

#[test]
fn plan_routes_uses_provider_routes_ids_and_skips_spent_exit_group_when_backup_exists() {
    let _g = VPN_TEST_LOCK.blocking_lock();
    let _cleanup = SurfsharkCleanup;
    let now = now_ms();
    let future = now + 600_000;
    native_surfshark::set_test_instances(vec![
        ("de-ber".into(), 47401, "1.1.1.1".into()),
        ("de-fra".into(), 47402, "2.2.2.2".into()),
    ]);
    let settings = json!({
        "routeId": "direct",
        "exhaustedFailover": true,
        "allowDirect": true,
        "routes": [
            { "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true },
            { "id": "direct", "kind": "direct", "enabled": true }
        ],
        "surfshark": {
            "enabled": true,
            "mode": "spread",
            "skip": true,
            "regions": ["de-ber", "de-fra"],
            "spent": { "1.1.1.1": future, "2.2.2.2": future }
        }
    });
    let cursor = AtomicUsize::new(0);
    // Explicit provider routes.ids with backups=false must fail with Surfshark's exact reason.
    let no_backup = json!({ "routes": { "ids": ["surfshark"], "backups": false } });
    let err = plan_routes_for_provider(&settings, &no_backup, "free", now, &cursor).unwrap_err();
    assert!(err.contains("Surfshark"));
    assert!(err.contains("OpenCode Free allowance"));

    // Explicit provider routes.ids with backups=true must skip exhausted surfshark and pick direct.
    let with_backup = json!({ "routes": { "ids": ["surfshark"], "backups": true } });
    let ids = plan_routes_for_provider(&settings, &with_backup, "free", now, &cursor).unwrap();
    assert_eq!(ids, vec!["direct".to_owned()]);

    // Non-OpenCode provider still sees surfshark as usable even when OpenCode IPs are spent.
    let other_ids = plan_routes_for_provider(&settings, &no_backup, "openai", now, &cursor).unwrap();
    assert_eq!(other_ids, vec!["surfshark".to_owned()]);
}

#[test]
fn surfshark_picks_only_clean_location_when_others_already_spent() {
    let _g = VPN_TEST_LOCK.blocking_lock();
    let _cleanup = SurfsharkCleanup;
    let now = now_ms();
    let future = now + 600_000;
    native_surfshark::set_test_instances(vec![
        ("de-ber".into(), 47401, "86.38.98.49".into()),
        ("de-fra".into(), 47402, "138.199.19.205".into()),
        ("uk-lon".into(), 47403, "212.116.231.16".into()),
    ]);
    let settings = json!({
        "surfshark": {
            "enabled": true,
            "mode": "spread",
            "skip": true,
            "regions": ["de-ber", "de-fra", "uk-lon"],
            "spent": {
                "86.38.98.49": future,
                "212.116.231.16": future
            }
        }
    });
    let pick = native_surfshark::pick_exit(&settings, &HashSet::new(), ExitScope::OpenCode).unwrap();
    assert_eq!(pick.region, "de-fra");
    assert_eq!(pick.port, 47402);

    // Scope isolation: non-OpenCode requests still round-robin across all 3.
    let p1 = native_surfshark::pick_exit(&settings, &HashSet::new(), ExitScope::Other).unwrap();
    let p2 = native_surfshark::pick_exit(&settings, &HashSet::new(), ExitScope::Other).unwrap();
    let p3 = native_surfshark::pick_exit(&settings, &HashSet::new(), ExitScope::Other).unwrap();
    let seen: HashSet<String> = [p1.region, p2.region, p3.region].into_iter().collect();
    assert_eq!(seen.len(), 3);
}

#[tokio::test]
async fn surfshark_live_request_tries_all_connected_locations_and_marks_spent_until_working_one_answers() {
    let _g = VPN_TEST_LOCK.lock().await;
    let _cleanup = SurfsharkCleanup;
    let h1 = Arc::new(AtomicUsize::new(0));
    let h2 = Arc::new(AtomicUsize::new(0));
    let h3 = Arc::new(AtomicUsize::new(0));
    let s1 = spawn_socks5_forwarder(spawn_mock_opencode(true, h1.clone()).await).await;
    let s2 = spawn_socks5_forwarder(spawn_mock_opencode(true, h2.clone()).await).await;
    let s3 = spawn_socks5_forwarder(spawn_mock_opencode(false, h3.clone()).await).await;

    native_surfshark::set_test_instances(vec![
        ("de-ber".into(), s1, "86.38.98.49".into()),
        ("uk-lon".into(), s2, "212.116.231.16".into()),
        ("de-fra".into(), s3, "138.199.19.205".into()),
    ]);
    let settings = json!({
        "enabled": true,
        "routeId": "surfshark",
        "routes": [{ "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true }],
        "providers": [{ "id": "opencode", "kind": "opencode", "baseUrl": "http://127.0.0.1:9", "enabled": true }],
        "surfshark": {
            "enabled": true,
            "mode": "spread",
            "skip": true,
            "renew": false,
            "regions": ["de-ber", "uk-lon", "de-fra"]
        }
    });
    let (state, _dir) = make_test_state(settings.clone()).await;
    let model = ModelRecord {
        id: "opencode/deepseek-v4.1-flash-free".into(),
        upstream_id: "deepseek-v4.1-flash-free".into(),
        provider_id: "opencode".into(),
        api: "openai/chat".into(),
        ..ModelRecord::default()
    };
    // The loopback server speaks OpenAI chat. Keep OpenCode exit scope in send_on_route.
    let config = json!({ "id": "opencode", "kind": "openai", "baseUrl": "http://127.0.0.1:9" });
    let chat = json!({ "model": model.id, "messages": [{ "role": "user", "content": "hi" }], "stream": true });
    let now = now_ms();
    let outcome = send_on_route(
        &state,
        &settings,
        &model,
        &config,
        "opencode",
        "surfshark",
        &chat,
        Duration::from_secs(10),
        now,
        &BTreeMap::new(),
        None,
    )
    .await;
    match outcome {
        RouteSendOutcome::Stream { route_label, region, .. } => {
            assert_eq!(route_label, "surfshark:de-fra");
            assert_eq!(region.as_deref(), Some("de-fra"));
        }
        RouteSendOutcome::Refused { message, .. } => panic!("unexpected refusal: {message}"),
        RouteSendOutcome::RelayError { message, .. } | RouteSendOutcome::Failed { message, .. } => panic!("unexpected failure: {message}"),
    }
    // Round-robin starts at de-ber (429 -> marked spent), skips straight to de-fra (200 OK),
    // and stops as soon as a working location answers.
    let c1 = h1.load(Ordering::SeqCst);
    let c2 = h2.load(Ordering::SeqCst);
    let c3 = h3.load(Ordering::SeqCst);
    assert_eq!(c3, 1);
    assert!(c1 >= 1 || c2 >= 1);

    let saved = crate::storage::load_settings(&state.backend.state_dir).unwrap();
    if c1 > 0 {
        assert!(spent_until_for(&saved, "surfshark", "86.38.98.49", now) > now);
    }
    if c2 > 0 {
        assert!(spent_until_for(&saved, "surfshark", "212.116.231.16", now) > now);
    }
    assert_eq!(spent_until_for(&saved, "surfshark", "138.199.19.205", now), 0);
}

#[tokio::test]
async fn surfshark_reports_clean_error_when_every_connected_location_is_spent() {
    let _g = VPN_TEST_LOCK.lock().await;
    let _cleanup = SurfsharkCleanup;
    let h1 = Arc::new(AtomicUsize::new(0));
    let h2 = Arc::new(AtomicUsize::new(0));
    let s1 = spawn_socks5_forwarder(spawn_mock_opencode(true, h1.clone()).await).await;
    let s2 = spawn_socks5_forwarder(spawn_mock_opencode(true, h2.clone()).await).await;

    native_surfshark::set_test_instances(vec![
        ("de-ber".into(), s1, "86.38.98.49".into()),
        ("uk-lon".into(), s2, "212.116.231.16".into()),
    ]);
    let settings = json!({
        "enabled": true,
        "routeId": "surfshark",
        "routes": [{ "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true }],
        "providers": [{ "id": "opencode", "kind": "opencode", "baseUrl": "http://127.0.0.1:9", "enabled": true }],
        "surfshark": {
            "enabled": true,
            "mode": "spread",
            "skip": true,
            "renew": false,
            "regions": ["de-ber", "uk-lon"]
        }
    });
    let (state, _dir) = make_test_state(settings.clone()).await;
    let model = ModelRecord {
        id: "opencode/deepseek-v4.1-flash-free".into(),
        upstream_id: "deepseek-v4.1-flash-free".into(),
        provider_id: "opencode".into(),
        api: "openai/chat".into(),
        ..ModelRecord::default()
    };
    // The loopback server speaks OpenAI chat. Keep OpenCode exit scope in send_on_route.
    let config = json!({ "id": "opencode", "kind": "openai", "baseUrl": "http://127.0.0.1:9" });
    let chat = json!({ "model": model.id, "messages": [{ "role": "user", "content": "hi" }], "stream": true });
    let now = now_ms();
    let outcome = send_on_route(
        &state,
        &settings,
        &model,
        &config,
        "opencode",
        "surfshark",
        &chat,
        Duration::from_secs(10),
        now,
        &BTreeMap::new(),
        None,
    )
    .await;
    match outcome {
        RouteSendOutcome::Refused {
            status,
            message,
            exhausted,
            ..
        } => {
            assert_eq!(status, 429);
            assert!(exhausted);
            assert!(message.contains("Tried 2 Surfshark location(s)."));
            assert!(!message.contains('{'));
        }
        RouteSendOutcome::Stream { .. } => panic!("expected refusal"),
        RouteSendOutcome::RelayError { message, .. } | RouteSendOutcome::Failed { message, .. } => panic!("unexpected failure: {message}"),
    }
    // Each location receives 1 real request + 1 canary confirmation request.
    assert_eq!(h1.load(Ordering::SeqCst), 2);
    assert_eq!(h2.load(Ordering::SeqCst), 2);
}

include!("route_parity_cases.rs");
include!("relay_policy_cases.rs");

include!("vpn_probe_cases.rs");

include!("relay_outage_cases.rs");

include!("vpn_selection_cases.rs");

#[tokio::test]
async fn disconnected_manual_routes_refuse_dispatch_and_dashboard_checks_by_name() {
    let _guard = VPN_TEST_LOCK.lock().await;
    super::native_psiphon::clear_test_instances();
    native_surfshark::clear_test_instances();
    for (id, name) in [("psiphon","Psiphon"), ("surfshark","Surfshark")] {
        let settings = json!({
            "providers":[{"id":"local","kind":"openai","enabled":true,"baseUrl":"http://127.0.0.1:1/v1"}],
            "routeId":id,
            "routes":[{"id":id,"kind":"proxy","name":name,"url":format!("{id}://local"),"enabled":true}]
        });
        let (state, _dir) = make_test_state(settings.clone()).await;
        let result = super::native_exit_resolver::resolve_scoped_exit(
            &settings, Some(id), &state.proxies, now_ms(), ExitScope::Other);
        let reason = result.err().expect("a disconnected route must not use Direct");
        assert!(reason.contains(id) && reason.contains("not connected"), "{reason}");
        let (code, report) = tokio::time::timeout(
            Duration::from_secs(2),
            super::native_route_test::handle(&state, &json!({"id":id,"providerId":"local"})),
        ).await.unwrap();
        assert_eq!(code, StatusCode::BAD_GATEWAY, "{report}");
        assert_eq!(report["ok"], false);
        let summary = report["summary"].as_str().unwrap();
        assert!(summary.contains(name) && summary.contains("not connected"), "{report}");
    }
}

#[path = "dashboard_probe_cases.rs"]
mod dashboard_probe_cases;
