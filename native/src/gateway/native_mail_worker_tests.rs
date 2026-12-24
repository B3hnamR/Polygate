//! Loopback tests for pure-Rust Cloudflare Mail Worker preflight, KV binding,
//! `/inbox` URL normalization, routing, and probe count/error reporting.
use super::compatible_exit::Exit;
use super::native_mail_worker::{MailEndpoints, configure_routing, deploy, preflight, test_inbox};
use axum::{
    Router,
    routing::{get, post, put},
};
use serde_json::json;
use tokio::net::TcpListener;

#[tokio::test]
async fn preflights_deploys_with_kv_routes_and_probes_inbox_over_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acct = "abcdef0123456789abcdef0123456789";
    let app = Router::new()
        .route(
            "/client/v4/accounts",
            get(|| async {
                axum::Json(
                    json!({ "result": [{ "id": "abcdef0123456789abcdef0123456789", "name": "Test Acct" }] }),
                )
            }),
        )
        .route(
            &format!("/client/v4/accounts/{acct}/workers/subdomain"),
            get(|| async { axum::Json(json!({ "result": { "subdomain": "mailteam" } })) }),
        )
        .route(
            &format!("/client/v4/accounts/{acct}/storage/kv/namespaces"),
            get(|| async { axum::Json(json!({ "result": [] })) }).post(|| async {
                axum::Json(json!({ "result": { "id": "kv-ns-1", "title": "MAIL" } }))
            }),
        )
        .route(
            "/client/v4/zones",
            get(|| async {
                axum::Json(
                    json!({ "result": [{ "id": "z1", "name": "example.com", "status": "active" }] }),
                )
            }),
        )
        .route(
            "/client/v4/zones/z1/email/routing/dns",
            post(|| async { axum::Json(json!({ "success": true })) }),
        )
        .route(
            "/client/v4/zones/z1/email/routing/enable",
            post(|| async { axum::Json(json!({ "success": true })) }),
        )
        .route(
            "/client/v4/zones/z1/email/routing/rules/catch_all",
            put(|| async { axum::Json(json!({ "success": true })) }).get(|| async {
                axum::Json(json!({
                    "success": true,
                    "result": {
                        "tag": "ca-1",
                        "enabled": true,
                        "matchers": [{ "type": "all" }],
                        "actions": [{ "type": "worker", "value": ["zai-mail"] }]
                    }
                }))
            }),
        )
        .route(
            &format!("/client/v4/accounts/{acct}/workers/scripts/zai-mail"),
            put(|| async { axum::Json(json!({ "success": true })) }),
        )
        .route(
            &format!("/client/v4/accounts/{acct}/workers/scripts/zai-mail/subdomain"),
            post(|| async { axum::Json(json!({ "success": true })) }),
        )
        .route(
            "/inbox",
            get(|| async { axum::Json(json!([{ "to": "a@example.com" }, { "to": "b@example.com" }])) }),
        )
        .route(
            "/bad",
            get(|| async { (axum::http::StatusCode::NOT_FOUND, "not found") }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let ep = MailEndpoints {
        cf_api: format!("http://{addr}/client/v4"),
    };
    let pre = preflight(
        &client,
        Exit::Direct {},
        &ep,
        "",
        "cf-tok-1234",
        Some("u@example.test"),
    )
    .await
    .unwrap();
    assert_eq!(pre["ok"], true);
    assert_eq!(pre["accountId"], acct);
    assert_eq!(pre["accounts"][0]["id"], acct);
    assert!(pre["checks"].as_array().unwrap().len() >= 3);
    assert!(pre["caveat"].is_string());

    let dep = deploy(
        &client,
        Exit::Direct {},
        &ep,
        acct,
        "cf-tok-1234",
        None,
        "zai-mail",
        None,
    )
    .await
    .unwrap();
    assert_eq!(dep["ok"], true);
    assert_eq!(dep["workerUrl"], "https://zai-mail.mailteam.workers.dev");
    assert_eq!(
        dep["inboxUrl"],
        "https://zai-mail.mailteam.workers.dev/inbox"
    );
    assert_eq!(dep["kvNamespaceId"], "kv-ns-1");
    assert_eq!(dep["inboxSecret"].as_str().unwrap().len(), 48);

    let rt = configure_routing(
        &client,
        Exit::Direct {},
        &ep,
        "example.com",
        "",
        "cf-tok-1234",
        Some("u@example.test"),
        "zai-mail",
    )
    .await
    .unwrap();
    assert_eq!(rt["ok"], true);
    assert_eq!(rt["routingStatus"], "routed");

    // Bare URL normalizes cleanly to /inbox and reports message count.
    let probe = test_inbox(&client, Exit::Direct {}, &format!("http://{addr}"), "sec-1")
        .await
        .unwrap();
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["status"], 200);
    assert_eq!(probe["count"], 2);
    assert_eq!(probe["inboxUrl"], format!("http://{addr}/inbox"));

    // Non-200 includes clear error message (no blank red banner).
    let fail = test_inbox(
        &client,
        Exit::Direct {},
        &format!("http://{addr}/bad"),
        "sec-1",
    )
    .await
    .unwrap();
    assert_eq!(fail["ok"], false);
    assert!(fail["error"].as_str().unwrap().contains("404"));

    // Empty token must NOT insert "***" between every character.
    let err_empty = super::native_mail_worker::extract_cf_error(None, "Bad request", "");
    assert_eq!(err_empty, "Bad request");
    let err_redacted =
        super::native_mail_worker::extract_cf_error(None, "Bad tok-xyz", "tok-xyz");
    assert_eq!(err_redacted, "Bad ***");

    // qualifies_start honors available_units (including string numbers).
    let raw_bal = json!({
        "plans": [{
            "user_plan_id": "up1",
            "plan_id": "zcode-v3-start-plan-free",
            "status": "active",
            "starts_at": 1,
            "ends_at": 2_000_000_000
        }],
        "balances": [{
            "user_plan_id": "up1",
            "available_units": "42"
        }]
    });
    assert!(super::native_zai_client::qualifies_start(&raw_bal, 1_700_000_000_000));
}
