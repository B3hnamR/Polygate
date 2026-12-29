//! Loopback integration tests for `native_relay_deploy` across Vercel, Netlify,
//! Cloudflare Workers, and Deno Deploy (deploy, duplicate rejection, remove, plan inspect).
use super::compatible_exit::Exit;
use super::native_relay_deploy::{
    DeployInput, Endpoints, deploy_relay, inspect_vercel, redact, remove_from_platform, store_zip,
};
use axum::{
    Router,
    http::StatusCode,
    routing::{delete, get, patch, post, put},
};
use serde_json::json;
use tokio::net::TcpListener;

#[test]
fn builds_valid_store_zip_and_redacts_secrets() {
    let z = store_zip(&[("relay.js", "export default 1;")]);
    assert_eq!(&z[0..4], b"PK\x03\x04");
    assert!(z.windows(4).any(|w| w == b"PK\x05\x06"));
    let cleaned = redact("bad token secret-xyz happened", &["secret-xyz"]);
    assert!(!cleaned.contains("secret-xyz"));
    assert!(cleaned.contains("***"));
}

#[tokio::test]
async fn deploys_all_four_platforms_and_removes_over_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cf_acct = "0123456789abcdef0123456789abcdef";
    let app = Router::new()
            .route(
                "/v2/teams",
                get(|| async {
                    axum::Json(json!({
                        "teams": [{ "id": "team_1", "slug": "demo-team", "billing": { "plan": "hobby" } }]
                    }))
                }),
            )
            .route(
                "/v9/projects",
                get(|| async {
                    axum::Json(json!({ "projects": [{ "id": "p1" }], "pagination": {} }))
                }),
            )
            .route(
                "/v9/projects/my-relay",
                get(|| async { (StatusCode::NOT_FOUND, "{}") })
                    .delete(|| async { (StatusCode::OK, "{}") }),
            )
            .route(
                "/v9/projects/taken-relay",
                get(|| async { (StatusCode::OK, r#"{"id":"p1"}"#) }),
            )
            .route(
                "/v13/deployments",
                post(|| async {
                    axum::Json(json!({
                        "id": "dep-1",
                        "readyState": "READY",
                        "alias": ["my-relay-example-team.vercel.app", "my-relay.vercel.app"]
                    }))
                }),
            )
            // Netlify mock.
            .route(
                "/api/v1/sites",
                post(|| async {
                    axum::Json(json!({
                        "id": "site-1",
                        "name": "nl-relay",
                        "account_id": "acc-1",
                        "default_domain": "nl-relay.netlify.app"
                    }))
                }),
            )
            .route(
                "/api/v1/sites/site-1",
                patch(|| async { axum::Json(json!({ "ok": true })) })
                    .delete(|| async { (StatusCode::NO_CONTENT, "") }),
            )
            .route(
                "/api/v1/accounts/acc-1/env",
                post(|| async { axum::Json(json!([])) }),
            )
            .route(
                "/api/v1/sites/site-1/deploys",
                post(|| async {
                    axum::Json(json!({ "id": "nd-1", "state": "ready", "required": [] }))
                }),
            )
            .route(
                "/api/v1/deploys/nd-1/functions/relay",
                put(|| async { axum::Json(json!({ "ok": true })) }),
            )
            // Cloudflare mock.
            .route(
                &format!("/client/v4/accounts/{cf_acct}/workers/subdomain"),
                get(|| async { axum::Json(json!({ "result": { "subdomain": "myteam" } })) }),
            )
            .route(
                &format!("/client/v4/accounts/{cf_acct}/workers/scripts/cf-relay"),
                get(|| async { StatusCode::NOT_FOUND })
                    .put(|| async { axum::Json(json!({ "success": true })) })
                    .delete(|| async { axum::Json(json!({ "success": true })) }),
            )
            .route(
                &format!("/client/v4/accounts/{cf_acct}/workers/scripts/cf-relay/subdomain"),
                post(|| async { axum::Json(json!({ "success": true })) }),
            )
            // Deno Deploy mock.
            .route(
                "/v2/apps",
                post(|| async { axum::Json(json!({ "id": "app-1" })) }),
            )
            .route(
                "/v2/apps/app-1/deploy",
                post(|| async { axum::Json(json!({ "id": "rev-1", "status": "succeeded" })) }),
            )
            .route(
                "/v2/apps/app-1",
                delete(|| async { (StatusCode::OK, "{}") }),
            );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let ep = Endpoints {
        vercel: format!("http://{addr}"),
        netlify: format!("http://{addr}/api/v1"),
        cloudflare: format!("http://{addr}/client/v4"),
        deno: format!("http://{addr}/v2"),
        poll_ms: 5,
        verify_ms: 0,
        verify_attempts: 1,
        verification_fixture: None,
        worker_streak: 1,
    };
    // Deployment replies contain public-looking hostnames. Keep all verification
    // requests on this mock server, including HTTPS CONNECT attempts.
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(reqwest::Proxy::https(format!("http://{addr}")).unwrap())
        .build().unwrap();

    // Vercel deploy + duplicate rejection + remove.
    let res = deploy_relay(
        &client,
        Exit::Direct {},
        &ep,
        DeployInput {
            platform: "vercel".into(),
            token: "vcp-secret-token".into(),
            name: Some("my-relay".into()),
            region: Some("fra1".into()),
            team_id: None,
            runtime: Some("bun".into()),
            account_id: None,
            update: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.url, "https://my-relay.vercel.app");
    let dup = deploy_relay(
        &client,
        Exit::Direct {},
        &ep,
        DeployInput {
            platform: "vercel".into(),
            token: "vcp-secret-token".into(),
            name: Some("taken-relay".into()),
            region: Some("fra1".into()),
            team_id: None,
            runtime: None,
            account_id: None,
            update: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(dup.0, 409);
    remove_from_platform(
        &client,
        Exit::Direct {},
        &ep,
        "vercel",
        "vcp-secret-token",
        "my-relay",
        None,
        None,
        None,
    )
    .await
    .unwrap();

    // Netlify deploy + remove.
    let nl = deploy_relay(
        &client,
        Exit::Direct {},
        &ep,
        DeployInput {
            platform: "netlify".into(),
            token: "nfp-secret-token".into(),
            name: Some("nl-relay".into()),
            region: None,
            team_id: None,
            runtime: None,
            account_id: None,
            update: None,
        },
    )
    .await
    .unwrap();
    assert!(nl.buffered);
    assert_eq!(nl.site_id.as_deref(), Some("site-1"));
    remove_from_platform(
        &client,
        Exit::Direct {},
        &ep,
        "netlify",
        "nfp-secret-token",
        "nl-relay",
        Some("site-1"),
        None,
        None,
    )
    .await
    .unwrap();

    // Cloudflare deploy + remove.
    let cf = deploy_relay(
        &client,
        Exit::Direct {},
        &ep,
        DeployInput {
            platform: "cloudflare".into(),
            token: "cf-secret-token".into(),
            name: Some("cf-relay".into()),
            region: None,
            team_id: None,
            runtime: None,
            account_id: Some(cf_acct.into()),
            update: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(cf.url, "https://cf-relay.myteam.workers.dev");
    assert_eq!(cf.only.as_deref(), Some("kilo"));
    remove_from_platform(
        &client,
        Exit::Direct {},
        &ep,
        "cloudflare",
        "cf-secret-token",
        "cf-relay",
        None,
        Some(cf_acct),
        None,
    )
    .await
    .unwrap();

    // Deno Deploy + remove.
    let dn = deploy_relay(
        &client,
        Exit::Direct {},
        &ep,
        DeployInput {
            platform: "deno".into(),
            token: "ddp-secret-token".into(),
            name: Some("dn-relay".into()),
            region: None,
            team_id: None,
            runtime: None,
            account_id: Some("my-org.deno.net".into()),
            update: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(dn.url, "https://dn-relay.my-org.deno.net");
    assert_eq!(dn.site_id.as_deref(), Some("app-1"));
    remove_from_platform(
        &client,
        Exit::Direct {},
        &ep,
        "deno",
        "ddp-secret-token",
        "dn-relay",
        Some("app-1"),
        Some("my-org"),
        None,
    )
    .await
    .unwrap();

    // Vercel plan inspection.
    let plan = inspect_vercel(&client, Exit::Direct {}, &ep, "vcp-secret-token", None)
        .await
        .unwrap();
    assert_eq!(plan["plan"], "hobby");
    assert_eq!(plan["team"], "demo-team");
    assert_eq!(plan["projects"], 1);
    assert_eq!(plan["limits"]["regionsPerProject"], 1);
}

#[path = "deployment_cases.rs"]
mod deployment_cases;
