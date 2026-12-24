//! Live loopback integration tests verifying upgraded `native_net_misc_routes`,
//! `native_zai_routes`, `native_freebuff_routes`, and `native_core_ui_routes` executors
//! with zero Bun worker and zero mock stubs.
use super::agent_journal::AgentJournal;
use super::dashboard_auth::LoginGate;
use super::http::Backend;
use super::mcp_hub::McpHub;
use super::model_registry::ModelRegistry;
use super::native_diagnostics::EventLogbook;
use super::native_notifications::Notifier;
use super::native_relay::RelayPool;
use super::native_server::{self, StandaloneState};
use super::provider_registry::ProviderRegistry;
use super::proxy_pool::ProxyPool;
use super::route_selector::RouteSelector;
use axum::{
    Router,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

#[tokio::test]
async fn live_executors_probe_routes_mcp_kilo_freebuff_breaker_and_browser_spec() {
    // 1. Spawn real loopback upstream services (route target, MCP JSON-RPC, Kilo catalog, Freebuff catalog).
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_app = Router::new()
        .route("/ping", get(|| async { "pong" }))
        .route(
            "/mcp",
            post(|axum::Json(req): axum::Json<Value>| async move {
                axum::Json(json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": { "tools": [{ "name": "echo", "description": "Echo" }] }
                }))
            }),
        )
        .route(
            "/kilo/models",
            get(|| async {
                axum::Json(json!({
                    "data": [{ "id": "free-live", "isFree": true }, { "id": "paid-live", "isFree": false }]
                }))
            }),
        )
        .route(
            "/deepai_code/models",
            get(|headers: axum::http::HeaderMap| async move {
                if headers
                    .get("x-deepai-code-theos")
                    .and_then(|v| v.to_str().ok())
                    == Some("10")
                {
                    (axum::http::StatusCode::OK, "{}")
                } else {
                    (axum::http::StatusCode::UPGRADE_REQUIRED, "upgrade")
                }
            }),
        )
        .route(
            "/get_usage_summary",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["api-key"], "da-live-key");
                (axum::http::StatusCode::OK, r#"{"used":17}"#)
            }),
        )
        .route(
            "/api/v1/freebuff/models",
            get(|| async { axum::Json(json!({ "data": [{ "id": "fb-live-1" }] })) }),
        )
        .route(
            "/proxies.txt",
            get(|| async { "http://127.0.0.1:8080\nsocks5://127.0.0.1:1080\n\n" }),
        )
        .route(
            "/openai/chat/completions",
            post(|axum::Json(req): axum::Json<Value>| async move {
                // Every client request is streamed upstream, as in backend/protocols.ts.
                assert_eq!(req["stream"], true);
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n",
                )
            }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(upstream_listener, upstream_app).await;
    });
    let up = format!("http://{upstream_addr}");

    // 2. Boot standalone Bun-free server pointed at a temp vault.
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x55u8; 32]).unwrap();
    crate::storage::save_settings(
        &state_dir,
        json!({
            "enabled": true,
            "routeId": "direct",
            "providers": [{ "id": "kilo", "kind": "kilo", "enabled": true }],
            "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
            "keys": [{ "id": "k", "value": "pg-live" }]
        }),
    )
    .unwrap();

    let mut providers = ProviderRegistry::default();
    if let Some(fb) = Arc::get_mut(&mut providers.freebuff) {
        fb.base_url = up.clone();
    }
    if let Some(da) = Arc::get_mut(&mut providers.deepai) {
        da.base_url = up.clone();
    }
    let providers = Arc::new(providers);
    let models = Arc::new(ModelRegistry::default());
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "live-tok".into(),
            state_dir,
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        },
        session_key: [0x33u8; 32],
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models: models.clone(),
        selector: Arc::new(RouteSelector::default()),
        providers: providers.clone(),
        mcp: Arc::new(McpHub::default()),
        agent: Arc::new(Mutex::new(
            AgentJournal::open(&dir.path().join("agent")).unwrap(),
        )),
        events: EventLogbook::default(),
        metrics: super::native_metrics::MetricsStore::default(),
        notifier: Notifier::default(),
        proxies: ProxyPool::default(),
        relays: RelayPool::default(),
        captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
        zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
        keys: Default::default(),
    };
    let srv_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_addr = srv_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(srv_listener, native_server::router(state)).await;
    });

    let base = format!("http://{srv_addr}");
    let client = reqwest::Client::new();
    let auth = "Bearer live-tok";

    // Route latency test.
    let rt: Value = client
        .post(format!("{base}/admin/routes/test"))
        .header("authorization", auth)
        .json(&json!({ "url": format!("{up}/ping") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rt["ok"], true);
    assert_eq!(rt["status"], 200);
    assert_eq!(rt["chat"], "ok");
    assert!(!rt["summary"].as_str().unwrap_or("").is_empty());

    // Route test dialog mode ({ id, providerId }) returns non-empty summary & fail-closes missing route.
    let rt_miss: Value = client
        .post(format!("{base}/admin/routes/test"))
        .header("authorization", auth)
        .json(&json!({ "id": "missing-route", "providerId": "opencode" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rt_miss["ok"], false);
    assert_eq!(rt_miss["chat"], "unknown");
    assert!(
        rt_miss["summary"]
            .as_str()
            .unwrap()
            .contains("missing-route")
    );

    // Real MCP connectivity test.
    let mt: Value = client
        .post(format!("{base}/admin/mcp/test"))
        .header("authorization", auth)
        .json(&json!({ "url": format!("{up}/mcp") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mt["ok"], true);
    assert_eq!(mt["tools"].as_array().unwrap().len(), 1);
    assert_eq!(mt["tools"][0]["name"], "echo");

    // Real Kilo provider probe populates ModelRegistry.
    let kp: Value = client
        .post(format!("{base}/admin/probe/provider"))
        .header("authorization", auth)
        .json(&json!({ "providerId": "kilo", "baseUrl": format!("{up}/kilo") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(kp["ok"], true);
    assert_eq!(kp["models"], 1);
    assert!(models.get("kilo/free-live").is_some());

    // Real Freebuff catalog refresh also registers models in ModelRegistry.
    let fb: Value = client
        .post(format!("{base}/admin/freebuff/catalog/refresh"))
        .header("authorization", auth)
        .json(&json!({ "accessToken": "tok-fb" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fb["ok"], true);
    assert_eq!(fb["models"][0]["id"], "fb-live-1");
    assert_eq!(fb["models"][0]["availableNow"], true);
    assert!(models.get("freebuff/fb-live-1").is_some());

    // Real proxy import -> scan -> remove.
    client
        .post(format!("{base}/admin/proxies/import"))
        .header("authorization", auth)
        .json(&json!({ "proxies": ["socks5://127.0.0.1:1080"] }))
        .send()
        .await
        .unwrap();
    let scan: Value = client
        .post(format!("{base}/admin/proxies/scan"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scan["total"], 1);
    let rem: Value = client
        .post(format!("{base}/admin/proxies/remove"))
        .header("authorization", auth)
        .json(&json!({ "all": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rem["ok"], true);

    // Real Z.ai breaker reset.
    let br: Value = client
        .post(format!("{base}/admin/zai/breaker/reset"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(br["ok"], true);
    assert_eq!(br["open"], false);

    // Real Chrome-for-Testing pinned spec in /admin/browser/install.
    let b: Value = client
        .get(format!("{base}/admin/browser/install"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(b["revision"], "1248");
    assert_eq!(b["version"], "156.0.8078.4");

    // Proxy sources save + live test + attach + role switch + real /admin/pool entries.
    let ps: Value = client
        .post(format!("{base}/admin/proxies/sources"))
        .header("authorization", auth)
        .json(&json!({ "sources": [format!("{up}/proxies.txt")] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(ps["sources"].is_array());
    let pst: Value = client
        .post(format!("{base}/admin/proxies/sources/test"))
        .header("authorization", auth)
        .json(&json!({ "url": format!("{up}/proxies.txt") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pst["error"], "");
    assert_eq!(pst["count"], 2);
    let att: Value = client
        .post(format!("{base}/admin/proxy/attach"))
        .header("authorization", auth)
        .json(&json!({ "urls": ["http://127.0.0.1:8080"], "select": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(att["ok"], true);
    assert_eq!(att["added"], 1);
    let pool: Value = client
        .get(format!("{base}/admin/pool"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pool["entries"].as_array().unwrap().len(), 1);
    assert_eq!(pool["route"]["active"], true);
    let role: Value = client
        .post(format!("{base}/admin/pool/role"))
        .header("authorization", auth)
        .json(&json!({ "select": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(role["ok"], true);

    // Relay inspect rejects non-Vercel platforms (matching backend/admin.ts:1098).
    let ri_resp = client
        .post(format!("{base}/admin/relays/inspect"))
        .header("authorization", auth)
        .json(&json!({ "url": format!("{up}/ping") }))
        .send()
        .await
        .unwrap();
    assert_eq!(ri_resp.status(), 400);
    let ri: Value = ri_resp.json().await.unwrap();
    assert!(ri["error"]
        .as_str()
        .unwrap_or("")
        .contains("Only Vercel accounts can be inspected"));
    let req_resp = client
        .get(format!("{base}/admin/request?id=missing"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap();
    assert_eq!(req_resp.status(), 404);
    let req_d: Value = req_resp.json().await.unwrap();
    assert!(req_d["error"].is_string());
    let fb_cp: Value = client
        .post(format!("{base}/admin/freebuff/workspace/clear-pending"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fb_cp["ok"], true);

    // Real providers/detect returns array shape expected by UI.
    let det: Value = client
        .post(format!("{base}/admin/providers/detect"))
        .header("authorization", auth)
        .json(&json!({ "baseUrl": format!("{up}/kilo") }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(det["ok"], true);
    assert!(det["models"].is_array());
    assert_eq!(det["models"][0], "free-live");

    // Honest offline VPN binary lookup (no live registration, no generic nativePending).
    let warp_inst: Value = client
        .post(format!("{base}/admin/warp/install"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(warp_inst.get("nativePending").is_none());
    assert!(warp_inst.get("binary").is_some());
    assert_eq!(warp_inst["installed"], true);

    // Live OpenAI-compatible chat + zero-buffer SSE + metrics recording + strict no-Direct fallback.
    client
        .post(format!("{base}/admin/providers"))
        .header("authorization", auth)
        .json(&json!({ "id": "oa", "kind": "openai", "enabled": true, "baseUrl": format!("{up}/openai") }))
        .send()
        .await
        .unwrap();
    models.upsert(crate::gateway::model_registry::ModelRecord {
        id: "oa/m-live".into(),
        provider_id: "oa".into(),
        upstream_id: "m-live".into(),
        name: "M Live".into(),
        state: crate::gateway::model_registry::ModelState::Available,
        ..Default::default()
    });
    let chat_resp = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-api-key", "pg-live")
        .json(&json!({ "model": "oa/m-live", "messages": [{ "role": "user", "content": "hi" }], "stream": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat_resp.status(), 200);
    let sse_resp = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-api-key", "pg-live")
        .json(&json!({ "model": "oa/m-live", "messages": [{ "role": "user", "content": "hi" }], "stream": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), 200);
    assert!(sse_resp.text().await.unwrap().contains("[DONE]"));

    let live_metrics: Value = client
        .get(format!("{base}/admin/metrics"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(live_metrics["requests"], 2);
    // The streamed answer is metered too.
    assert_eq!(live_metrics["inputTokens"], 20);
    assert_eq!(live_metrics["outputTokens"], 10);
    assert_eq!(live_metrics["byStatus"].as_array().unwrap().len(), 1);

    // Agent git inspection requires explicit consent; cancel returns ok.
    let git_unconfirmed = client
        .post(format!("{base}/admin/agent/session/git"))
        .header("authorization", auth)
        .json(&json!({ "id": "s1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(git_unconfirmed.status(), 400);
    let ag_cancel: Value = client
        .post(format!("{base}/admin/agent/session/cancel"))
        .header("authorization", auth)
        .json(&json!({ "id": "s1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ag_cancel["ok"], true);
    assert_eq!(ag_cancel["canceled"], true);

    // Real /admin/relays/report and /admin/deepai/routing/fix (no nativePending).
    let rep: Value = client
        .get(format!("{base}/admin/relays/report"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rep["days"], 7);
    assert!(rep["relays"].is_array());
    let rep30: Value = client
        .get(format!("{base}/admin/relays/report?days=30"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rep30["days"], 30);

    // Wave 2C: proxy import honors proto + ip:port:user:pass, and sources get generated IDs.
    let imp: Value = client
        .post(format!("{base}/admin/proxies/import"))
        .header("authorization", auth)
        .json(&json!({
            "proto": "socks5",
            "text": "127.0.0.1:1081\n127.0.0.1:1082:u:p"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp["ok"], true);
    assert_eq!(imp["running"], true);
    let (parsed, _) = super::native_proxy_parser::parse_proxy_text("127.0.0.1:1081\n127.0.0.1:1082:u:p", "socks5", false);
    assert_eq!(parsed.len(), 2);
    assert!(parsed.iter().any(|c| c.proxy == "socks5://u:p@127.0.0.1:1082"));
    let srcs: Value = client
        .post(format!("{base}/admin/proxies/sources"))
        .header("authorization", auth)
        .json(&json!({ "sources": [{ "name": "List A", "url": "https://example.com/p.txt" }] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        srcs["sources"][0]["id"]
            .as_str()
            .is_some_and(|s| s.starts_with("src-"))
    );
    client
        .post(format!("{base}/admin/proxies/remove"))
        .header("authorization", auth)
        .json(&json!({ "all": true }))
        .send()
        .await
        .unwrap();

    // Wave 2C: HTTPS GET returns computed url/httpUrl/daysLeft/redirect/staging and custom mode persists.
    let future_exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 10 * 86_400_000;
    let apply_https: Value = client
        .post(format!("{base}/admin/https/apply"))
        .header("authorization", auth)
        .json(&json!({
            "mode": "custom",
            "domain": "gw.example.com",
            "port": 8443,
            "httpPort": 8080,
            "redirect": true,
            "staging": true,
            "expiresAt": future_exp,
            "certPem": "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n",
            "keyPem": "-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----\n"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(apply_https["ok"], true);
    let https_get: Value = client
        .get(format!("{base}/admin/https"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(https_get["mode"], "custom");
    assert_eq!(https_get["redirect"], true);
    assert_eq!(https_get["staging"], true);
    assert_eq!(https_get["url"], "https://gw.example.com:8443");
    assert_eq!(https_get["httpUrl"], "http://gw.example.com:8080");
    assert!(https_get["daysLeft"].as_i64().unwrap_or(0) >= 9);
    client
        .post(format!("{base}/admin/https/disable"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    let fix_err = client.post(format!("{base}/admin/deepai/routing/fix")).header("authorization", auth).json(&json!({})).send().await.unwrap();
    assert_eq!(fix_err.status(), 400);
    // Wave 3A: DeepAI GET snapshot exposes full pool + settings lanes, and account actions work.
    let da_add: Value = client
        .post(format!("{base}/admin/deepai/add"))
        .header("authorization", auth)
        .json(&json!({ "name": "da-test", "apiKey": "da-k-1", "theos": { "remaining": 7.5, "granted": 10.0 } }))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(da_add["ok"], true);
    let fix: Value = client.post(format!("{base}/admin/deepai/routing/fix")).header("authorization", auth).json(&json!({})).send().await.unwrap().json().await.unwrap();
    assert_eq!(fix["ok"], true);
    assert!(fix["proxies"].is_array() && fix["cleanCount"].is_number());
    let _ = client.post(format!("{base}/admin/deepai/routing/stop")).header("authorization", auth).json(&json!({})).send().await;
    let da_id = da_add["id"].as_str().unwrap().to_owned();
    assert_eq!(da_add["pool"]["totalTheos"], 7.5);
    assert_eq!(da_add["pool"]["knownTheosAccounts"], 1);
    assert!(da_add["pool"]["lane"].is_string());
    assert!(da_add["settings"]["effectiveLane"].is_string());
    let da_act: Value = client
        .post(format!("{base}/admin/deepai/account"))
        .header("authorization", auth)
        .json(&json!({ "id": da_id, "assignMachine": true, "clearErrors": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(da_act["ok"], true);
    assert!(
        da_act["accounts"][0]["machineId"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    client
        .post(format!("{base}/admin/deepai/remove"))
        .header("authorization", auth)
        .json(&json!({ "id": da_id }))
        .send()
        .await
        .unwrap();

    // Freebuff Ed25519 device-key rotation never returns privatePkcs8Hex and includes full snapshot.
    let rot: Value = client
        .post(format!("{base}/admin/freebuff/device-key/rotate"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rot["ok"], true);
    assert_eq!(rot["publicKey"].as_str().unwrap().len(), 43);
    assert!(rot.get("privateKey").is_none());
    assert!(rot.get("privatePkcs8Hex").is_none());
    assert!(rot["accounts"].is_array());
    assert_eq!(rot["deviceKey"]["hasKey"], true);
    assert_eq!(rot["deviceKey"]["available"], true);
    assert!(rot["deviceKey"]["registrationsCount"].is_number());
    assert!(rot["pool"]["totalFreebucks"].is_number());

    // Z.ai captcha cards full loopback lifecycle (publish -> list -> img -> solve -> wait -> resolve).
    let pub_card: Value = client
        .post(format!("{base}/admin/zai/captcha-cards/publish"))
        .header("authorization", auth)
        .json(&json!({
            "workerId": "w-live",
            "bgDataUrl": "data:image/png;base64,iVBORw0KGgo=",
            "pieceDataUrl": "data:image/png;base64,iVBORw0KGgo=",
            "bgCssWidth": 300.0,
            "bgCssHeight": 150.0,
            "puzzleCssWidth": 40.0,
            "puzzleCssHeight": 40.0,
            "puzzleLeftCss": 10.0,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let card_id = pub_card["id"].as_str().unwrap();
    let img_resp = client
        .get(format!("{base}/admin/zai/captcha-cards/{card_id}/img/bg"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap();
    assert_eq!(img_resp.status(), 200);
    assert_eq!(img_resp.headers()["content-type"], "image/png");
    let solve_res: Value = client
        .post(format!("{base}/admin/zai/captcha-cards/solve"))
        .header("authorization", auth)
        .json(&json!({ "id": card_id, "distance": 123.0 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(solve_res["ok"], true);
    let waited: Value = client
        .get(format!(
            "{base}/admin/zai/captcha-cards/wait?id={card_id}&timeoutMs=1000"
        ))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(waited["action"], "solve");
    assert_eq!(waited["distance"], 123.0);
    let resolved: Value = client
        .post(format!("{base}/admin/zai/captcha-cards/resolve"))
        .header("authorization", auth)
        .json(&json!({ "id": card_id, "outcome": "solved" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resolved["ok"], true);

    // DeepAI detect-lane & usage summary over loopback.
    let add_da: Value = client
        .post(format!("{base}/admin/deepai/add"))
        .header("authorization", auth)
        .json(&json!({ "id": "da-1", "name": "live", "apiKey": "da-live-key", "enabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let da_id = add_da["id"].as_str().unwrap_or("da-1");
    let lane_res: Value = client
        .post(format!("{base}/admin/deepai/detect-lane"))
        .header("authorization", auth)
        .json(&json!({ "id": da_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(lane_res["ok"], true);
    assert_eq!(lane_res["lane"], "10");
    let usage_res: Value = client
        .post(format!("{base}/admin/deepai/usage"))
        .header("authorization", auth)
        .json(&json!({ "id": da_id }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(usage_res["usage"]["used"], 17);

    // Explicit /admin/discover with missing routeId MUST fail closed (never fall back to Direct).
    let disc_fail = client
        .post(format!("{base}/admin/discover"))
        .header("authorization", auth)
        .json(&json!({
            "providerId": "kilo",
            "baseUrl": format!("{up}/kilo"),
            "routeId": "missing-route",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(disc_fail.status(), 400);

    // Newly ported backend/admin.ts routes: mail/block, proxies/mark, captcha/status, generator/logs,
    // qwenwork/mail/provider (masked apiKey), workbuddy/qwenwork inspect, pool/stop.
    let zblock: Value = client
        .post(format!("{base}/admin/zai/mail/block"))
        .header("authorization", auth)
        .json(&json!({ "domain": "Spam.Example" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zblock["blockedDomains"], json!(["spam.example"]));
    let zmark: Value = client
        .post(format!("{base}/admin/zai/proxies/mark"))
        .header("authorization", auth)
        .json(&json!({ "url": "http://127.0.0.1:9999", "outcome": "bad" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zmark["ok"], true);
    let zverify: Value = client
        .post(format!("{base}/admin/zai/proxies/verify"))
        .header("authorization", auth)
        .json(&json!({ "preset": "fast", "urls": ["ftp://invalid-scheme"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zverify["ok"], true);
    assert_eq!(zverify["bad"], 1);
    let zproxies: Value = client
        .get(format!("{base}/admin/zai/proxies"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zproxies["badCount"], 2);
    assert_eq!(zproxies["config"]["preset"], "fast");
    let zcap: Value = client
        .get(format!("{base}/admin/zai/captcha/status"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zcap["minting"], false);
    let zlogs: Value = client
        .get(format!("{base}/admin/zai/generator/logs?id=w-none"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zlogs["logs"], json!([]));
    let qprov: Value = client
        .post(format!("{base}/admin/qwenwork/mail/provider"))
        .header("authorization", auth)
        .json(&json!({
            "mailProvider": "tempmail-lol",
            "tempmailLol": { "apiKey": "super-secret-mail-key" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(qprov["ok"], true);
    assert_ne!(
        qprov["mail"]["tempmailLol"]["apiKey"],
        "super-secret-mail-key"
    );
    let qmail: Value = client
        .get(format!("{base}/admin/qwenwork/mail"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(qmail["tempmailLol"]["apiKey"], "super-secret-mail-key");

    // Prometheus GET /metrics requires auth and sets security headers.
    let m_unauth = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(m_unauth.status(), 401);
    assert_eq!(m_unauth.headers()["x-content-type-options"], "nosniff");
    assert_eq!(m_unauth.headers()["referrer-policy"], "no-referrer");
    let m_resp = client
        .get(format!("{base}/metrics"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap();
    assert_eq!(m_resp.status(), 200);
    assert_eq!(
        m_resp.headers()["content-type"],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let m_text = m_resp.text().await.unwrap();
    assert!(m_text.contains("polygate_requests_24h{result=\"success\"}"));
    assert!(m_text.contains("polygate_models_ready "));
    assert!(m_text.contains("polygate_uptime_seconds "));

    // Cross-origin CSRF guard rejects foreign Origin on non-/v1/* routes.
    let csrf = client
        .get(format!("{base}/admin/state"))
        .header("authorization", auth)
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(csrf.status(), 403);
    let same_origin = client
        .get(format!("{base}/admin/state"))
        .header("authorization", auth)
        .header("origin", &base)
        .send()
        .await
        .unwrap();
    assert_eq!(same_origin.status(), 200);

    // Legacy POST /v1/completions translates prompt -> messages -> text_completion.
    let cmpl: Value = client
        .post(format!("{base}/v1/completions"))
        .header("x-api-key", "pg-live")
        .json(&json!({ "model": "oa/m-live", "prompt": "say hi" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cmpl["object"], "text_completion");
    assert_eq!(cmpl["choices"][0]["text"], "ok");
    let wb_resp = client
        .post(format!("{base}/admin/workbuddy/inspect"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(wb_resp.status(), 400);
    let wb_insp: Value = wb_resp.json().await.unwrap();
    assert!(
        wb_insp["error"]
            .as_str()
            .unwrap_or("")
            .contains("WorkBuddy")
    );
    let pool_stop: Value = client
        .post(format!("{base}/admin/pool/stop"))
        .header("authorization", auth)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pool_stop["ok"], true);

    // Switch to empty proxy-pool: MUST fail closed (never fall back to Direct).
    client
        .post(format!("{base}/admin/proxies/remove"))
        .header("authorization", auth)
        .json(&json!({ "id": "px-0" }))
        .send()
        .await
        .unwrap();
    client
        .post(format!("{base}/admin/pool/role"))
        .header("authorization", auth)
        .json(&json!({ "select": true }))
        .send()
        .await
        .unwrap();
    let refused = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-api-key", "pg-live")
        .json(&json!({ "model": "oa/m-live", "messages": [{ "role": "user", "content": "hi" }], "stream": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 502);
}
