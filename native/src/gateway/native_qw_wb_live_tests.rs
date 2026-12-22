//! Loopback integration tests for live QwenWork and WorkBuddy OAuth/balance/import flows.
use super::native_server::StandaloneState;
use crate::gateway::{
    agent_journal::AgentJournal, dashboard_auth::LoginGate, http::Backend, mcp_hub::McpHub,
    model_registry::ModelRegistry, native_captcha_cards::CaptchaCardHub,
    native_diagnostics::EventLogbook, native_metrics::MetricsStore, native_notifications::Notifier,
    native_relay::RelayPool, native_server::router, native_zai_generator::ZaiGeneratorHub,
    provider_registry::ProviderRegistry, proxy_pool::ProxyPool, route_selector::RouteSelector,
};
use axum::{
    Router,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

#[tokio::test]
async fn qwenwork_and_workbuddy_oauth_balance_refresh_and_import_work_over_loopback() {
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let base = format!("http://{up_addr}");
    let auth_url = format!("{base}/login-page");
    let up = Router::new()
            .route(
                "/api/v1/deviceToken/poll",
                get(|| async {
                    axum::Json(json!({
                        "device_token": "hdr.e30.sig",
                        "refresh_token": "q-ref",
                        "user_id": "q-u1",
                        "user_name": "Qwen Test"
                    }))
                }),
            )
            .route(
                "/api/v1/adapter/user/account-context",
                get(|| async {
                    axum::Json(json!({
                        "data": { "credits": 420, "total": 500, "available": 420 }
                    }))
                }),
            )
            .route(
                "/api/v1/adapter/user/balance",
                get(|| async { axum::Json(json!({ "credits": 420, "total": 500 })) }),
            )
            .route(
                "/v2/plugin/auth/state",
                post(move || {
                    let u = auth_url.clone();
                    async move { axum::Json(json!({ "data": { "authUrl": u, "state": "wb-remote-1" } })) }
                }),
            )
            .route(
                "/v2/plugin/auth/token",
                get(|| async { axum::Json(json!({ "data": { "accessToken": "wb-tok", "refreshToken": "wb-ref", "expiresIn": 3600 } })) }),
            )
            .route(
                "/v2/plugin/login/account",
                get(|| async { axum::Json(json!({ "data": { "uid": "wb1", "nickname": "WB Tester" } })) }),
            )
            .route(
                "/billing/meter/get-user-resource-summary",
                post(|| async { axum::Json(json!({ "data": { "remaining": 250, "total": 1000 } })) }),
            );
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, up).await;
    });

    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x55u8; 32]).unwrap();
    crate::storage::save_settings(
        &state_dir,
        json!({
            "enabled": true,
            "routeId": "direct",
            "providers": [
                { "id": "qwenwork", "kind": "qwenwork", "enabled": true, "baseUrl": base },
                { "id": "workbuddy", "kind": "workbuddy", "enabled": true, "baseUrl": base }
            ],
            "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
            "keys": []
        }),
    )
    .unwrap();
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "adm".into(),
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
        agent: Arc::new(Mutex::new(
            AgentJournal::open(&dir.path().join("agent")).unwrap(),
        )),
        events: EventLogbook::default(),
        metrics: MetricsStore::default(),
        notifier: Notifier::default(),
        proxies: ProxyPool::default(),
        relays: RelayPool::default(),
        captcha_cards: CaptchaCardHub::default(),
        zai_generator: ZaiGeneratorHub::default(),
        keys: Default::default(),
    };
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, router(state)).await;
    });
    let url = format!("http://{addr}/admin");
    let c = reqwest::Client::new();

    // QwenWork: login -> poll -> checkBalance -> refreshAll -> import
    let ql: Value = c
        .post(format!("{url}/qwenwork/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "login" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        ql["url"]
            .as_str()
            .unwrap()
            .contains("challenge_method%3DS256")
    );
    let qp: Value = c
        .post(format!("{url}/qwenwork/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "poll", "state": ql["state"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(qp["done"], true);
    assert_eq!(qp["uid"], "q-u1");
    let qb: Value = c
        .post(format!("{url}/qwenwork/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "checkBalance", "uid": "q-u1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(qb["balance"]["credits"], 420);
    let qr: Value = c
        .post(format!("{url}/qwenwork/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "refreshAll" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(qr["refreshed"], 1);
    let qi: Value = c.post(format!("{url}/qwenwork/accounts")).bearer_auth("adm")
            .json(&json!({ "action": "import", "text": r#"[{"user_id":"q-imp","account_token":"tok-i"}]"# }))
            .send().await.unwrap().json().await.unwrap();
    assert_eq!(qi["imported"], 1);

    // WorkBuddy: login -> poll -> balance -> refreshAll
    let wl: Value = c
        .post(format!("{url}/workbuddy/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "login", "site": "intl" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(wl["state"].is_string());
    let wp: Value = c
        .post(format!("{url}/workbuddy/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "poll", "state": wl["state"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wp["done"], true);
    let wb: Value = c
        .post(format!("{url}/workbuddy/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "balance", "uid": "global:wb1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wb["credits"].as_f64(), Some(250.0));
    let wr: Value = c
        .post(format!("{url}/workbuddy/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "refreshAll" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wr["refreshed"], 1);
}
