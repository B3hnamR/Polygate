//! End-to-end standalone Bun-free Axum server integration test suite.
use super::native_server::{StandaloneState, router};
use crate::gateway::{
    agent_journal::AgentJournal,
    dashboard_auth::{self, LoginGate},
    http::Backend,
    mcp_hub::McpHub,
    model_registry::{ModelRecord, ModelRegistry, ModelState},
    native_diagnostics::EventLogbook,
    native_metrics::MetricsStore,
    native_notifications::Notifier,
    native_relay::RelayPool,
    provider_registry::ProviderRegistry,
    proxy_pool::ProxyPool,
    route_selector::RouteSelector,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

#[tokio::test]
async fn serves_full_bun_free_admin_cookie_settings_crud_backup_and_models_flow() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x77u8; 32]).unwrap();
    let (salt, hash) = dashboard_auth::hash_password("native-password-1", None).unwrap();
    crate::storage::save_settings(
        &state_dir,
        json!({
            "enabled": true,
            "routeId": "direct",
            "admin": { "epoch": 1, "password": { "salt": salt, "hash": hash } },
            "providers": [{ "id": "kilo", "enabled": true, "kind": "kilo" }],
            "routes": [{ "id": "direct", "enabled": true, "kind": "direct" }],
            "keys": [{ "id": "k0", "value": "pg-test-0" }]
        }),
    )
    .unwrap();

    let models = Arc::new(ModelRegistry::default());
    models.upsert(ModelRecord {
        id: "kilo/free-1".into(),
        provider_id: "kilo".into(),
        upstream_id: "free-1".into(),
        name: "Free 1".into(),
        state: ModelState::Available,
        context: 200_000,
        output: 32_000,
        tools: true,
        reasoning: true,
        ..ModelRecord::default()
    });

    let agent_dir = dir.path().join("agent");
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "adm-tok".into(),
            state_dir,
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        },
        session_key: [0x22u8; 32],
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models,
        selector: Arc::new(RouteSelector::default()),
        providers: Arc::new(ProviderRegistry::default()),
        mcp: Arc::new(McpHub::default()),
        agent: Arc::new(Mutex::new(AgentJournal::open(&agent_dir).unwrap())),
        events: EventLogbook::default(),
        metrics: MetricsStore::default(),
        notifier: Notifier::default(),
        proxies: ProxyPool::default(),
        relays: RelayPool::default(),
        captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
        zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
        keys: Default::default(),
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    assert_eq!(
        client
            .get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{base}/readyz"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let whoami_unauth = client
        .get(format!("{base}/admin/whoami"))
        .send()
        .await
        .unwrap();
    assert_eq!(whoami_unauth.status(), 200);
    let whoami_body: Value = whoami_unauth.json().await.unwrap();
    assert_eq!(whoami_body["authenticated"], false);
    assert_eq!(
        client
            .get(format!("{base}/admin/state"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    let login = client
        .post(format!("{base}/admin/login"))
        .json(&json!({ "password": "native-password-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 200);
    let set_cookie = login.headers()["set-cookie"].to_str().unwrap().to_owned();
    let blocked=client.get(format!("{base}/admin/state")).header("host","evil.test")
        .header("origin","http://evil.test").header("cookie",set_cookie.split(';').next().unwrap()).send().await.unwrap();
    assert_eq!(blocked.status(),403);
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();
    // Shared admin handlers must remain behind authentication after dispatch changes.
    for path in ["/admin/oauth/start", "/admin/vpn/start"] {
        let url = format!("{base}{path}");
        let denied = client.post(&url).body("{").send().await.unwrap();
        assert!(matches!(denied.status().as_u16(), 401 | 403), "{path}");
        let invalid = client.post(&url).header("cookie", &cookie_pair)
            .body("{").send().await.unwrap();
        assert_eq!(invalid.status(), 400, "{path}");
        assert_eq!(invalid.json::<Value>().await.unwrap()["error"], "bad_json");
    }

    assert_eq!(
        client
            .get(format!("{base}/admin/whoami"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/settings"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "strategy": "round_robin" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/providers"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": "p2", "kind": "openai", "baseUrl":"https://example.invalid", "enabled": true, "apiKey": "sk-test" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let preview: Value = client
        .post(format!("{base}/admin/route-preview"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(preview["candidates"][0]["id"], "kilo/free-1");
    assert_eq!(preview["sent"], false);
    assert_eq!(preview["steps"][0]["status"], "try");
    assert_eq!(preview["steps"][0]["via"], "direct");

    let models_http = client
        .get(format!("{base}/v1/models"))
        .header("x-api-key", "pg-test-0")
        .send()
        .await
        .unwrap();
    assert_eq!(
        models_http.headers()["access-control-allow-origin"],
        "*"
    );
    let models_resp: Value = models_http.json().await.unwrap();
    assert_eq!(models_resp["data"].as_array().unwrap().len(), 2);
    let listed = models_resp["data"].as_array().unwrap().iter()
        .find(|m| m["id"] == "kilo/free-1").expect("model row");
    assert_eq!(listed["context_length"], 200_000);
    assert_eq!(listed["max_output_tokens"], 32_000);
    assert_eq!(listed["max_completion_tokens"], 32_000);
    assert_eq!(listed["top_provider"]["context_length"], 200_000);
    assert_eq!(listed["top_provider"]["max_completion_tokens"], 32_000);

    let mcp_options = client
        .request(reqwest::Method::OPTIONS, format!("{base}/mcp"))
        .header("origin", "https://example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(mcp_options.status(), 204);
    assert_eq!(
        mcp_options.headers()["access-control-allow-origin"],
        "*"
    );
    let mcp_xorigin = client
        .post(format!("{base}/mcp"))
        .header("origin", "https://example.com")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_ne!(mcp_xorigin.status(), 403);

    assert_eq!(
        client
            .post(format!("{base}/admin/checklist/ack"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": "k1" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    let gen_prov: Value = client
        .post(format!("{base}/admin/providers"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "kind": "openai", "baseUrl":"https://example.invalid", "name": "GenProv", "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!gen_prov["id"].as_str().unwrap_or("").is_empty());
    assert_eq!(gen_prov["provider"]["id"], gen_prov["id"]);

    let gen_route: Value = client
        .post(format!("{base}/admin/routes"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "kind": "proxy", "url": "http://127.0.0.1:18080" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!gen_route["id"].as_str().unwrap_or("").is_empty());
    assert_eq!(gen_route["route"]["id"], gen_route["id"]);

    assert_eq!(
        client
            .get(format!("{base}/admin/version"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    assert_eq!(
        client
            .post(format!("{base}/admin/routes"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": "r1", "kind": "proxy", "url": "http://127.0.0.1:8080" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/routes/delete"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": "direct" }))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/keys"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "name": "Dev" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client.post(format!("{base}/admin/accounts")).header("cookie", &cookie_pair).json(&json!({ "provider": "zai", "account": { "id": "z1", "token": "jwt-1", "credits": 5.0 } })).send().await.unwrap().status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/mcp/servers"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": "fs", "name": "Files", "enabled": true, "command": "mcp-fs" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/agent/trust"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "path": "C:\\Repo" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let dash: Value = client
        .get(format!("{base}/admin/state"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dash["label"], "v2-Rust");
    assert_eq!(dash["server"]["mode"], "desktop");
    assert!(dash["models"].is_array());
    assert!(dash["logs"].is_array());
    assert!(dash["ready"]["issues"].is_array());
    assert!(dash["inboxWarnings"].is_array());
    assert!(dash["routeInfo"].is_object());
    for (_, info) in dash["routeInfo"].as_object().unwrap() {
        let tone = info["tone"].as_str().unwrap_or("");
        assert!(
            matches!(tone, "healthy" | "cooldown" | "error" | "neutral"),
            "invalid routeInfo tone: {tone}"
        );
        let role = info["role"].as_str().unwrap_or("");
        assert!(
            matches!(role, "active" | "backup" | "off"),
            "invalid routeInfo role: {role}"
        );
    }
    assert!(dash["backup"].is_array());
    if let Some(first_b) = dash["backup"].as_array().unwrap().first() {
        assert!(first_b.is_object(), "backup entries must be objects");
        assert!(first_b["id"].is_string());
        assert!(first_b["usable"].is_boolean());
        assert!(first_b["why"].is_string());
    }
    assert!(dash["settings"]["providers"].is_array());
    assert_eq!(dash["poolCounts"]["zai"], 1);
    assert_eq!(dash["mcp"]["servers"].as_array().unwrap().len(), 1);
    assert_eq!(dash["vpn"]["warp"]["state"], "disconnected");

    let metrics_json: Value = client
        .get(format!("{base}/admin/metrics"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for arr in [
        "hourly",
        "byModel",
        "byRoute",
        "byProvider",
        "byKey",
        "failures",
        "performance",
        "providerHistory",
    ] {
        assert!(metrics_json[arr].is_array(), "metrics.{arr} must be array");
    }

    let usage_7: Value = client
        .get(format!("{base}/admin/usage?days=7"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(usage_7["days"], 7);

    assert_eq!(
        client
            .get(format!("{base}/v1/models"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(format!("{base}/mcp"))
            .header("authorization", "Bearer pg-test-0")
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/v1/messages/count_tokens"))
            .header("x-api-key", "pg-test-0")
            .json(&json!({ "messages": [{ "role": "user", "content": "hi" }] }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let imp: Value = client
        .post(format!("{base}/admin/accounts/import"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "provider": "qwenwork", "raw": "a@b.com:jwt-q1\na@b.com:jwt-q1\n" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp["imported"], 1);
    assert_eq!(imp["duplicates"], 1);
    assert_eq!(
        client
            .get(format!("{base}/admin/diagnostics"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/proxy/check"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "url": "socks5://127.0.0.1:1080" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let tools_resp: Value = client
        .get(format!("{base}/admin/agent/tools"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tools_resp["tools"].as_array().unwrap().len(), 6);
    let oauth: Value = client
        .post(format!("{base}/admin/oauth/start"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "callbackPath": "/cb" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(oauth["redirectUrl"].as_str().unwrap().contains("/cb"));
    assert_eq!(oauth["challenge"].as_str().unwrap().len(), 43);

    for (ep, check) in [
        ("/admin/state", "state"),
        ("/admin/pool", "pool"),
        ("/admin/relays/report?days=7", "relays"),
        ("/admin/warp/status", "warp"),
        ("/admin/psiphon/status", "psiphon"),
        ("/admin/surfshark/status", "surfshark"),
        ("/admin/tor/status", "tor"),
        ("/admin/lantern/status", "lantern"),
        ("/admin/urnetwork/status", "urnetwork"),
        ("/admin/mullvad/status", "mullvad"),
        ("/admin/windscribe/status", "windscribe"),
        ("/admin/mcp", "mcp"),
        ("/admin/events", "events"),
        ("/admin/freebuff", "freebuff"),
        ("/admin/zai/doctor", "doctor"),
        ("/admin/zai/doctor/repair", "repair"),
        ("/admin/zai/client-sync", "client-sync"),
    ] {
        let body: Value = client
            .get(format!("{base}{ep}"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        match check {
            "state" => {
                assert!(body["checks"].is_object());
                assert!(body["routeInfo"].is_object());
                assert_eq!(body["server"]["mode"], "desktop");
                assert!(body["ready"]["checklist"].is_array());
            }
            "pool" => {
                assert!(body["api"]["gate"].is_number());
                assert!(body["entries"].is_array());
                assert!(body["counts"]["all"].is_number());
            }
            "relays" => assert!(body["relays"].is_array()),
            "warp" => {
                assert!(body["tunnels"].is_array());
                assert!(body["helper"]["installed"].is_boolean());
                assert!(body["config"]["split"].is_string());
            }
            "psiphon" => {
                assert!(body["regions"].is_array());
                assert!(body["available"].is_array());
                assert!(body["config"]["regions"].is_array());
            }
            "surfshark" => {
                assert!(body["regions"].is_array());
                assert!(body["servers"].is_array());
                assert!(body["keys"]["saved"].is_boolean());
            }
            "tor" => {
                assert!(body["installed"].is_boolean());
                assert!(body["socksPort"].is_number());
                assert!(body["controlPort"].is_number());
            }
            "lantern" => {
                assert!(body["installed"].is_boolean());
                assert!(body["httpPort"].is_number());
                assert!(body["config"].is_object());
            }
            "urnetwork" => {
                assert!(body["hasAccount"].is_boolean());
                assert!(body.get("jwt").is_none());
                assert!(body.get("seedphrase").is_none());
                assert!(body.get("proxyUrl").is_none());
            }
            "mullvad" | "windscribe" => {
                assert_eq!(body["client"], check);
                assert!(body["installed"].is_boolean());
                assert!(body["owned"].is_boolean());
            }
            "mcp" => {
                assert!(body["builtinTools"].is_array());
                assert!(body["servers"].is_array());
            }
            "events" => {
                assert!(body["entries"].is_array());
                assert!(body["sources"].is_array());
                assert!(body["levels"].is_object());
            }
            "freebuff" => {
                assert!(body["deviceWorker"]["running"].is_boolean());
                assert!(body["pool"]["cooling"].is_number());
                assert!(body["ads"]["requests"].is_number());
            }
            "doctor" => assert!(body["checks"].is_array()),
            "repair" => assert!(body["running"].is_boolean()),
            "client-sync" => assert!(body["modelsMissingFlag"].is_array()),
            _ => unreachable!(),
        }
    }

    for ep in [
        "/admin/zai",
        "/admin/freebuff",
        "/admin/deepai",
        "/admin/qwenwork/accounts",
        "/admin/workbuddy/accounts",
        "/admin/metrics",
        "/admin/updates",
        "/admin/events/export",
        "/admin/https",
        "/admin/warp/status",
        "/admin/zai/doctor",
        "/admin/zai/claims/status",
        "/admin/zai/autogen",
        "/admin/zai/generator",
        "/admin/zai/proxies",
        "/admin/freebuff/account/session",
        "/admin/freebuff/threads",
        "/admin/freebuff/proposals",
        "/admin/deepai/routing",
        "/admin/qwenwork/signup",
        "/admin/surfshark/keys",
        "/admin/browser/install",
    ] {
        assert_eq!(
            client
                .get(format!("{base}{ep}"))
                .header("cookie", &cookie_pair)
                .send()
                .await
                .unwrap()
                .status(),
            200,
            "GET {ep} failed"
        );
    }

    let saved_chain: Value = client
        .post(format!("{base}/admin/chains/save"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "name": "fast", "models": ["kilo/free-1"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved_chain["ok"], true);
    assert_eq!(saved_chain["chain"]["name"], "fast");
    assert!(!saved_chain["chain"]["id"].as_str().unwrap().is_empty());
    assert_eq!(
        client
            .post(format!("{base}/admin/qwenwork/mail/blocked/clear"))
            .header("cookie", &cookie_pair)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/proxies/import"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "proxies": ["socks5://127.0.0.1:1080", "ftp://bad"] }))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["imported"],
        1
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/mcp/servers/toggle"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": "fs", "enabled": false }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    let eng: Value = client
        .get(format!("{base}/admin/agent/engine"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(eng["state"], "running");
    assert_eq!(eng["installed"], true);
    for (action,expected) in [("stop","stopped"),("start","running")] {
        let response=client.post(format!("{base}/admin/agent/engine/{action}"))
            .header("cookie",&cookie_pair).json(&json!({})).send().await.unwrap();
        assert_eq!(response.status(),200);
        let status:Value=client.get(format!("{base}/admin/agent/engine"))
            .header("cookie",&cookie_pair).send().await.unwrap().json().await.unwrap();
        assert_eq!(status["state"],expected);
        if action=="stop" {
            let refused=client.post(format!("{base}/admin/agent/session/prompt"))
                .header("cookie",&cookie_pair).json(&json!({"id":"fixture","prompt":"hi"})).send().await.unwrap();
            assert_eq!(refused.status(),409);
        }
    }
    let created: Value = client
        .post(format!("{base}/admin/agent/session/create"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "title": "Night test", "folder": "C:\\demo" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["id"].as_str().unwrap().to_owned();
    let sess_get: Value = client
        .get(format!("{base}/admin/agent/session?id={sid}"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sess_get["reconnect"]["connected"], true);
    assert!(sess_get["approvals"].is_array());
    assert_eq!(
        client
            .post(format!("{base}/admin/agent/session/approve"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": sid, "request": "r1", "decision": "session" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let undo: Value = client
        .post(format!("{base}/admin/agent/session/undo"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "id": sid }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(undo["error"]["type"],"agent_undo_conflict", "No snapshot exists for a new session");
    client
        .post(format!("{base}/admin/agent/trust/allow"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "folder": "C:\\demo" }))
        .send()
        .await
        .unwrap();
    let trust: Value = client
        .get(format!("{base}/admin/agent/trust?folder=C%3A%5Cdemo"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trust["trusted"], true);
    assert_eq!(trust["complete"], true);
    assert!(trust["files"].is_array());
    assert!(trust["problems"].is_array());
    assert!(
        trust["folders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("C:\\demo"))
    );
    let mcp_set: Value = client
        .post(format!("{base}/admin/mcp/settings"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "enabled": true, "builtin": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mcp_set["enabled"], true);
    assert_eq!(mcp_set["builtin"], true);
    let mcp_auto: Value = client
        .post(format!("{base}/admin/mcp/servers"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "url": "http://127.0.0.1:9999/mcp" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(mcp_auto["id"].as_str().is_some_and(|s| s.starts_with("mcp-")));
    assert!(mcp_auto["status"]["state"].is_string());
    let sess_list: Value = client
        .get(format!("{base}/admin/agent/sessions"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sess_list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        client
            .post(format!("{base}/admin/agent/session/delete"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "id": sid }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/agent/trust/allow"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "folder": "C:\\demo" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{base}/admin/agent/trust/revoke"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "folder": "C:\\demo" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
}
