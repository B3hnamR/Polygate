//! Loopback integration tests for live QwenWork and WorkBuddy OAuth/balance/import flows.
use super::native_server::StandaloneState;
use crate::gateway::{
    dashboard_auth::LoginGate, http::Backend, mcp_hub::McpHub,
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
    assert!(
        wl["url"].as_str().unwrap().contains("version=5.13.4"),
        "login url must carry desktop version param: {}",
        wl["url"]
    );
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

    // WorkBuddy import accepts the desktop auth.json shape and prefixes the realm uid.
    let wi: Value = c
        .post(format!("{url}/workbuddy/accounts"))
        .bearer_auth("adm")
        .json(&json!({
            "action": "import",
            "text": r#"{"auth":{"accessToken":"at-imp","refreshToken":"rt-imp","expiresAt":1800000000,"domain":"www.codebuddy.cn"},"account":{"uid":"u-imp","nickname":"Imported"}}"#
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wi["imported"], 1);
    let settings_after_import = crate::storage::load_settings(&dir.path().join("state")).unwrap();
    let imported = settings_after_import["workbuddy"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["uid"] == "cn:u-imp")
        .expect("imported WorkBuddy account");
    assert_eq!(imported["site"], "cn");
    assert_eq!(imported["token"], "at-imp");
    assert_eq!(imported["name"], "Imported");

    // Wave 3B: WorkBuddy poll converts relative expiresIn (3600s) to a future ms timestamp (not 1970).
    let settings_after = crate::storage::load_settings(&dir.path().join("state")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let wb_exp = settings_after["workbuddy"]["accounts"][0]["expires"]
        .as_u64()
        .unwrap_or(0);
    assert!(
        wb_exp > now + 1_000_000,
        "expected WorkBuddy expires ({wb_exp}) to be in future relative to {now}"
    );

    // Wave 3B: purgeUnusable honors reviewed list and reports unknownStateKept.
    let purge: Value = c
        .post(format!("{url}/qwenwork/accounts"))
        .bearer_auth("adm")
        .json(&json!({ "action": "purgeUnusable", "reviewed": ["nonexistent"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(purge["removed"], 0);
    assert!(purge["unknownStateKept"].as_u64().unwrap_or(0) >= 1);

    // Wave 3B: signup snapshot reads settings.qwenwork.mail.{tempmailLol, temptf}.
    let snap = super::native_qw_wb_accounts::public_qwen_signup_snapshot(&json!({
        "qwenwork": {
            "mail": {
                "mailProvider": "tempmail_lol",
                "tempmailLol": { "apiKey": "lol-secret", "domain": "demo.lol", "community": true },
                "temptf": { "providers": ["gmail"] }
            }
        }
    }));
    assert_eq!(snap["tempmailLolReady"], true);
    assert_eq!(snap["tempmailLol"]["domain"], "demo.lol");
    assert_eq!(snap["tempmailLol"]["community"], true);
    assert_eq!(snap["temptf"]["providers"], json!(["gmail"]));

    // Wave 3B: nested data.quota + data.plan and re-login preserving group/remark/paused.
    let mut acct = serde_json::Map::new();
    super::native_qw_wb_hubs::apply_qwen_context_update(
        &mut acct,
        &json!({ "plan": { "name": "Pro" }, "quota": { "remaining": 90, "total": 200, "exceeded": false } }),
    );
    assert_eq!(acct.get("plan"), Some(&json!("Pro")));
    assert_eq!(acct.get("credits"), Some(&json!(90.0)));
    assert_eq!(acct.get("total"), Some(&json!(200.0)));
    let mut s_preserve = json!({
        "qwenwork": {
            "accounts": [{
                "id": "u1", "uid": "u1", "token": "old",
                "group": "vip", "remark": "keep-me", "paused": true,
                "credits": 50.0, "total": 100.0, "history": [{ "after": 50.0 }]
            }]
        }
    });
    super::native_qw_wb_hubs::upsert_account_preserving(
        &mut s_preserve,
        "qwenwork",
        "u1",
        json!({
            "id": "u1", "uid": "u1", "token": "new",
            "group": "", "remark": "", "paused": false,
            "credits": Value::Null, "total": Value::Null, "history": []
        }),
    );
    let kept = &s_preserve["qwenwork"]["accounts"][0];
    assert_eq!(kept["token"], "new");
    assert_eq!(kept["group"], "vip");
    assert_eq!(kept["remark"], "keep-me");
    assert_eq!(kept["paused"], true);
    assert_eq!(kept["credits"], 50.0);
    assert_eq!(kept["history"].as_array().unwrap().len(), 1);

    // Wave 5E: string-number quota parsing + subscription metadata preservation.
    let mut acct_str = serde_json::Map::new();
    super::native_qw_wb_hubs::apply_qwen_context_update(
        &mut acct_str,
        &json!({
            "plan": { "name": "Plus", "tier": "pro", "auto_renew": true },
            "quota": { "remaining": "77.5", "total": "100", "exceeded": false }
        }),
    );
    assert_eq!(acct_str.get("credits"), Some(&json!(77.5)));
    assert_eq!(acct_str.get("total"), Some(&json!(100.0)));
    assert_eq!(acct_str["subscription"]["tier"], json!("pro"));
    assert_eq!(acct_str["subscription"]["auto_renew"], json!(true));
}

#[test]
fn qwen_explicit_quota_is_authoritative_and_projection_excludes_identity() {
    use super::native_qw_wb_hubs::{apply_qwen_context_update as apply, numeric_fields};
    let mut acct = serde_json::Map::new();
    acct.insert("credits".into(), json!(5));
    let before = acct.clone();
    apply(&mut acct, &json!({"quota":{"remaining":"bad","available":9,"exceeded":true}}));
    assert_eq!(acct, before);
    apply(&mut acct, &json!({"quota":{"exceeded":true}}));
    assert_eq!(acct["credits"], 0.0);
    assert_eq!(acct["exceeded"], true);
    assert_eq!(acct["history"][0]["delta"], -5.0);
    apply(&mut acct, &json!({"quota":{"remaining":0,"available":9}}));
    assert_eq!(acct["history"].as_array().unwrap().len(), 1);
    assert_eq!(acct["credits"], 0.0);
    let mut fresh = serde_json::Map::new();
    apply(&mut fresh, &json!({"quota":{"available":7,"exceeded":true}}));
    assert_eq!(fresh["credits"], 7.0);
    assert_eq!(fresh["exceeded"], true);
    assert!(!fresh.contains_key("history"));
    assert_eq!(numeric_fields(&json!({"balance":"2","used":0,"secret":1})), json!({"used":0}));
    apply(&mut fresh, &json!({"user":"private","token":"private","plan":{"name":"A","secret":"private"},"quota":{"remaining":"2","token":"private"}}));
    assert_eq!(fresh["subscription"], json!({"name":"A"}));
    assert_eq!(fresh["history"][0]["delta"], -5.0);
    assert!(!json!(fresh).to_string().contains("private"));
}

#[test]
fn workbuddy_package_totals_are_atomic_in_both_regions() {
    use super::native_qw_wb_hubs::{apply_credit_update, project_buddy_balance as read};
    let mut acct = serde_json::Map::new();
    acct.insert("credits".into(), json!(5));
    let item = json!({"CycleRemainCapacity":"2.25","CycleTotalCapacity":10,"token":"private","AccountId":"secret"});
    let (left, total) = read(&json!({"Packages":[item]}), "global").unwrap();
    assert_eq!((left, total), (2.25, Some(10.0)));
    apply_credit_update(&mut acct, left, total);
    assert_eq!(acct["history"][0]["delta"], -2.75);
    assert!(!json!(acct).to_string().contains("private"));
    let cn = json!({"Response":{"Data":{"Accounts":[{"CapacitySize":10,"CapacityRemain":2}]}}});
    let (left, total) = read(&cn, "cn").unwrap();
    assert_eq!((left,total), (2.0,Some(10.0)));
    apply_credit_update(&mut acct, left, total);
    apply_credit_update(&mut acct, left, total);
    assert_eq!(acct["history"].as_array().unwrap().len(),2);
    assert_eq!(read(&json!({"Packages":[{"CycleCapacitySize":8,"CycleCapacityRemain":1,"CapacitySize":20,"CapacityRemain":9}]}),"cn").unwrap(), (1.0,Some(8.0)));
    for rows in [json!([]), json!([{}]), json!([item,{}]), json!([{"CycleRemainCapacity":0}]),
        json!([{"CycleRemainCapacity":1e308,"CycleTotalCapacity":1e308},{"CycleRemainCapacity":1e308,"CycleTotalCapacity":1e308}])] {
        assert!(read(&json!({"Packages":rows}),"global").is_err());
    }
}
