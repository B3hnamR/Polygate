//! Integration tests covering Batch 1 and Batch 2 native Bun-free routes:
//! bearer-only `reset-password`, persistent `notifications`, forwarded-header guard on
//! `workers/password`, `freebuff/device-worker/derive`, `zai/import-app`, `deepai/import-app`,
//! `zai/claim` dry-run & claim over loopback, and `agent/session` trust gates.
use super::native_server::{StandaloneState, router};
use crate::gateway::{
    agent_journal::AgentJournal,
    dashboard_auth::{self, LoginGate},
    http::Backend,
    mcp_hub::McpHub,
    model_registry::ModelRegistry,
    native_captcha_cards::CaptchaCardHub,
    native_diagnostics::EventLogbook,
    native_metrics::MetricsStore,
    native_notifications::Notifier,
    native_relay::RelayPool,
    native_zai_generator::ZaiGeneratorHub,
    provider_registry::ProviderRegistry,
    proxy_pool::ProxyPool,
    route_selector::RouteSelector,
};
use axum::{
    Router,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

async fn spawn_state(base_url: &str) -> (String, std::path::PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x77u8; 32]).unwrap();
    let (salt, hash) = dashboard_auth::hash_password("native-pass-1", None).unwrap();
    crate::storage::save_settings(
        &state_dir,
        json!({
            "enabled": true,
            "routeId": "direct",
            "admin": { "epoch": 1, "password": { "salt": salt, "hash": hash } },
            "providers": [{ "id": "zai", "enabled": true, "kind": "zai", "baseUrl": base_url }],
            "routes": [{ "id": "direct", "enabled": true, "kind": "direct" }],
            "keys": [],
            "zai": {
                "accounts": [{ "id": "z-1", "token": "tok-z-1", "enabled": true, "deviceMid": "m1" }],
                "workers": [{ "id": "w-1", "startedAt": 100, "status": "finished", "password": "pw-1", "logs": ["done"] }]
            },
            "deepai": { "accounts": [] },
            "freebuff": { "accounts": [], "proposals": [{ "id": "p-1" }] }
        }),
    )
    .unwrap();
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "mgr-tok".into(),
            state_dir: state_dir.clone(),
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        },
        session_key: [0x33u8; 32],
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    (format!("http://{addr}"), state_dir, dir)
}

#[tokio::test]
async fn batch1_and_batch2_routes_enforce_auth_guards_and_persist_state() {
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up = Router::new()
        .route(
            "/zcode-plan/billing/preview",
            get(|| async { axum::Json(json!({ "plans": [{ "plan_id": "start" }] })) }),
        )
        .route(
            "/zcode-plan/billing/claim",
            post(|| async { axum::Json(json!({ "claimed": true })) }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, up).await;
    });

    let (base, state_dir, dir) = spawn_state(&format!("http://{up_addr}")).await;
    let client = reqwest::Client::new();

    // Login to get a cookie (non-manager session).
    let login = client
        .post(format!("{base}/admin/login"))
        .json(&json!({ "password": "native-pass-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 200);
    let cookie = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    // reset-password MUST reject cookie sessions (403) and allow bearer manager (200).
    let rp_cookie = client
        .post(format!("{base}/admin/reset-password"))
        .header("cookie", &cookie)
        .json(&json!({ "password": "new-password-2" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rp_cookie.status(), 403);
    let rp_bearer = client
        .post(format!("{base}/admin/reset-password"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "password": "new-password-2" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rp_bearer.status(), 200);

    // workers/password rejects forwarded requests (403) and returns no-store for local manager.
    let wp_fwd = client
        .post(format!("{base}/admin/zai/generator/workers/password"))
        .bearer_auth("mgr-tok")
        .header("x-forwarded-for", "203.0.113.10")
        .json(&json!({ "id": "w-1", "startedAt": 100 }))
        .send()
        .await
        .unwrap();
    assert_eq!(wp_fwd.status(), 403);
    let wp_ok = client
        .post(format!("{base}/admin/zai/generator/workers/password"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "id": "w-1", "startedAt": 100 }))
        .send()
        .await
        .unwrap();
    assert_eq!(wp_ok.status(), 200);
    assert_eq!(wp_ok.headers()["cache-control"], "no-store");
    assert_eq!(wp_ok.json::<Value>().await.unwrap()["password"], "pw-1");

    // freebuff proposals reads persisted vault data.
    let prop: Value = client
        .get(format!("{base}/admin/freebuff/proposals"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prop["proposals"][0]["id"], "p-1");

    // freebuff device-worker/derive computes deterministic SHA-256 binding.
    let derived: Value = client
        .post(format!("{base}/admin/freebuff/device-worker/derive"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "cwd": dir.path().to_string_lossy(), "installId": "inst-1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(derived["ok"], true);
    assert_eq!(derived["derived"]["bindingId"].as_str().unwrap().len(), 64);

    // zai/import-app & deepai/import-app read synthetic tempfiles cleanly.
    let zcred = dir.path().join("zcode-creds.json");
    std::fs::write(
        &zcred,
        r#"[{"account_id":"z-imp","access_token":"eyJhbGciOiJIUzI1NiJ9.eyJ1c2VyX2lkIjoiei1pbXAiLCJlbWFpbCI6ImltcEB0ZXN0LmxvY2FsIn0.sig","email":"imp@test.local"}]"#,
    )
    .unwrap();
    let zi: Value = client
        .post(format!("{base}/admin/zai/import-app"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "path": zcred.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(zi["ok"], true);
    assert_eq!(zi["imported"], 1);

    let dcred = dir.path().join("deepai-creds.json");
    std::fs::write(&dcred, r#"{"api_key":"da-imp-1","username":"impuser"}"#).unwrap();
    let di: Value = client
        .post(format!("{base}/admin/deepai/import-app"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "path": dcred.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(di["ok"], true);
    assert_eq!(di["imported"], true);

    // zai/claim dryRun preview + real claim over loopback.
    let prev: Value = client
        .post(format!("{base}/admin/zai/claim"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "id": "z-1", "dryRun": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prev["ok"], true);
    assert_eq!(prev["preview"]["plans"][0]["plan_id"], "start");

    let clm: Value = client
        .post(format!("{base}/admin/zai/claim"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "id": "z-1", "planId": "start" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clm["ok"], true);
    assert_eq!(clm["result"]["claimed"], true);

    // Persistent notifications CRUD.
    std::fs::write(
        state_dir.join("notifications.json"),
        r#"[{"id":"n1","read":false},{"id":"n2","read":false}]"#,
    )
    .unwrap();
    let n1: Value = client
        .get(format!("{base}/admin/notifications"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(n1["unread"], 2);
    let _ = client
        .post(format!("{base}/admin/notifications/dismiss"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "ids": ["n1"] }))
        .send()
        .await
        .unwrap();
    let n2: Value = client
        .get(format!("{base}/admin/notifications"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(n2["items"].as_array().unwrap().len(), 1);

    // agent/session/prompt refuses untrusted folders (403).
    let ag = client
        .post(format!("{base}/admin/agent/session/prompt"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "id": "s1", "prompt": "hi", "folder": "C:\\untrusted-xyz" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ag.status(), 403);

    // Z.ai generator & autogen snapshots include full UI-required defaults (options.ipSources, usableDomains, autogen.config).
    let gen_snap: Value = client
        .get(format!("{base}/admin/zai/generator"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(gen_snap["settings"]["options"]["ipSources"][0], "direct");
    assert!(gen_snap["usableDomains"].is_array());
    assert_eq!(gen_snap["autogen"]["config"]["ipSources"][0], "direct");
    assert!(gen_snap["autogen"]["counts"].is_object());
    assert!(gen_snap["autogen"]["events"].is_array());

    let ag_snap: Value = client
        .get(format!("{base}/admin/zai/autogen"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ag_snap["status"]["config"]["ipSources"][0], "direct");
    assert_eq!(ag_snap["savedConfig"]["ipSources"][0], "direct");

    let cl_st: Value = client
        .get(format!("{base}/admin/zai/claims/status"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cl_st["batch"]["results"].is_array());
    assert!(cl_st["schedule"]["dailyTime"].is_string());
    assert!(cl_st["weekend"].is_object());
    assert!(cl_st["captcha"].is_object());

    // Z.ai & QwenWork mail GET/POST defaults, domains/blockedDomains arrays, and secret masking/preservation.
    let mail0: Value = client
        .get(format!("{base}/admin/zai/mail"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(mail0["domains"].is_array());
    assert!(mail0["blockedDomains"].is_array());
    assert!(mail0["usableDomains"].is_array());
    assert_eq!(mail0["workerName"], "zai-mail");

    let mail_saved: Value = client
        .post(format!("{base}/admin/zai/mail"))
        .bearer_auth("mgr-tok")
        .json(&json!({
            "cfApiToken": "cf-secret-123",
            "inboxUrl": "https://mail.example.test",
            "domains": [{ "domain": "example.test", "enabled": true }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mail_saved["cfApiToken"], "••••••••");
    assert_eq!(mail_saved["cfApiTokenSet"], true);
    assert_eq!(mail_saved["ready"], false);
    assert_eq!(mail_saved["usableDomains"][0], "example.test");

    // Masked re-save preserves secret without clearing it.
    let mail_keep: Value = client
        .post(format!("{base}/admin/zai/mail"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "cfApiToken": "••••••••", "workerName": "custom-mail" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mail_keep["cfApiTokenSet"], true);
    assert_eq!(mail_keep["workerName"], "custom-mail");

    let qmail: Value = client
        .get(format!("{base}/admin/qwenwork/mail"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(qmail["domains"].is_array());
    assert_eq!(qmail["workerName"], "qwen-mail");

    let deliv_get = client
        .get(format!("{base}/admin/zai/mail/delivery"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(deliv_get.status(), 200);

    let deliv_bad = client
        .post(format!("{base}/admin/zai/mail/delivery"))
        .bearer_auth("mgr-tok")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(deliv_bad.status(), 400);

    // Regression checks from real-Rust headless UI crawl:
    // GET /admin/browser, GET /admin/freebuff, POST /admin/freebuff/settings (merge + full snapshot),
    // GET /admin/qwenwork/signup, POST /admin/{qwenwork,workbuddy}/accounts actions.
    let browser: Value = client
        .get(format!("{base}/admin/browser"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(browser["install"]["running"], false);

    let fb: Value = client
        .get(format!("{base}/admin/freebuff"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fb["settings"]["workspace"]["enabled"], false);
    assert_eq!(fb["settings"]["deviceWorker"]["enabled"], false);

    let fb_saved: Value = client
        .post(format!("{base}/admin/freebuff/settings"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "workspace": { "enabled": true, "workspaceId": "ws-1" } }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fb_saved["settings"]["workspace"]["enabled"], true);
    assert_eq!(fb_saved["settings"]["workspace"]["workspaceId"], "ws-1");
    assert_eq!(fb_saved["settings"]["deviceWorker"]["enabled"], false);

    let qsig: Value = client
        .get(format!("{base}/admin/qwenwork/signup"))
        .bearer_auth("mgr-tok")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(qsig["autogen"]["config"]["sources"].is_array());
    assert!(qsig["exitSummary"]["routes"].is_array());

    let qlist: Value = client
        .post(format!("{base}/admin/qwenwork/accounts"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "action": "list" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(qlist["accounts"].is_array());
    assert_eq!(qlist["strategy"], "failover");

    let qopts: Value = client
        .post(format!("{base}/admin/qwenwork/accounts"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "action": "settings" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(qopts["paceMs"], 500);

    let wlist: Value = client
        .post(format!("{base}/admin/workbuddy/accounts"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "action": "schedule" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wlist["strategy"], "weighted");

    // QwenWork signup config persistence & honest 503 when Chromium absent.
    let qsig_cfg: Value = client
        .post(format!("{base}/admin/qwenwork/signup"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "action": "autogen-config", "config": { "mode": "goal", "target": 7 } }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(qsig_cfg["autogen"]["config"]["target"], 7);

    let qsig_start = client
        .post(format!("{base}/admin/qwenwork/signup"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "action": "start" }))
        .send()
        .await
        .unwrap();
    assert!(matches!(qsig_start.status().as_u16(), 400 | 503));
    let qsig_body: Value = qsig_start.json().await.unwrap();
    assert!(qsig_body.get("nativePending").is_none());

    // Lone optional captcha/mint returns honest 501 (no nativePending flag anywhere).
    let mint = client
        .post(format!("{base}/admin/zai/captcha/mint"))
        .bearer_auth("mgr-tok")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(mint.status(), 501);
    let mint_body: Value = mint.json().await.unwrap();
    assert_eq!(mint_body["ok"], false);
    assert!(mint_body.get("nativePending").is_none());

    // Verify encrypted .pgbackup export + restore round-trip on real vault.
    let exported: Value = client
        .post(format!("{base}/admin/backup/export"))
        .bearer_auth("mgr-tok")
        .json(&json!({ "passphrase": "backup-passphrase-123" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(exported["content"].is_string());
    let restored = client
        .post(format!("{base}/admin/backup/restore"))
        .bearer_auth("mgr-tok")
        .json(&json!({
            "passphrase": "backup-passphrase-123",
            "content": exported["content"],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(restored.status(), 200);
}
