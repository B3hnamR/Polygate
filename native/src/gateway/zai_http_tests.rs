use super::compatible_exit::Exit;
use super::zai_http::{Transport, send};
use axum::{
    Router,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    routing::any,
};
use serde_json::json;
use tokio::net::TcpListener;

async fn spawn_echo_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        let method = req.method().to_string();
        let path = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_default();
        let has_auth = headers.contains_key("authorization");
        let has_captcha = headers.contains_key("x-aliyun-captcha-verify-param");
        let body = to_bytes(req.into_body(), 16 * 1024).await.unwrap();
        let body_str = String::from_utf8_lossy(&body).into_owned();
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": method,
                "path": path,
                "has_auth": has_auth,
                "has_captcha": has_captcha,
                "body": body_str,
            })),
        )
    }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn direct_exit() -> Exit {
    serde_json::from_value(json!({ "kind": "direct" })).unwrap()
}

#[tokio::test]
async fn zai_http_routes_allowed_operations_and_rejects_bad_shapes() {
    let base = spawn_echo_server().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // Balance GET with query string
    let t: Transport = serde_json::from_value(json!({
        "operation": "balance",
        "headers": { "authorization": "Bearer tok", "x-device-mid": "mid-1" }
    }))
    .unwrap();
    let resp = send(
        &client,
        direct_exit(),
        format!("{base}/zcode-plan/billing/balance?app_version=4.2.0"),
        t,
    )
    .await
    .unwrap();
    let data: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["has_auth"], true);
    assert_eq!(
        data["path"],
        "/zcode-plan/billing/balance?app_version=4.2.0"
    );

    // BillingClaim POST with captcha header and JSON body
    let t: Transport = serde_json::from_value(json!({
        "operation": "billingClaim",
        "headers": {
            "authorization": "Bearer tok",
            "content-type": "application/json",
            "x-aliyun-captcha-verify-param": "synthetic-param"
        },
        "body": "{\"plan_id\":\"zcode-v3-start-plan-1\"}"
    }))
    .unwrap();
    let resp = send(
        &client,
        direct_exit(),
        format!("{base}/zcode-plan/billing/claim"),
        t,
    )
    .await
    .unwrap();
    let data: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["has_captcha"], true);

    // ChatOauthAuthorize POST with form-urlencoded body
    let t: Transport = serde_json::from_value(json!({
        "operation": "chatOauthAuthorize",
        "headers": {
            "authorization": "Bearer web",
            "content-type": "application/x-www-form-urlencoded",
            "x-webui-csrf": "1"
        },
        "body": "client_id=abc&state=xyz"
    }))
    .unwrap();
    let resp = send(
        &client,
        direct_exit(),
        format!("{base}/api/oauth/authorize"),
        t,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // WorkOS authenticate needs no Authorization header
    let t: Transport = serde_json::from_value(json!({
        "operation": "workosAuthenticate",
        "headers": { "content-type": "application/json" },
        "body": "{\"grant_type\":\"refresh_token\"}"
    }))
    .unwrap();
    let resp = send(&client, direct_exit(), format!("{base}/authenticate"), t)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Reject unknown header
    let bad_hdr: Transport = serde_json::from_value(json!({
        "operation": "balance",
        "headers": { "authorization": "Bearer tok", "x-evil": "1" }
    }))
    .unwrap();
    assert_eq!(
        send(
            &client,
            direct_exit(),
            format!("{base}/zcode-plan/billing/balance"),
            bad_hdr
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject wrong path suffix
    let bad_path: Transport = serde_json::from_value(json!({
        "operation": "billingClaim",
        "headers": { "authorization": "Bearer tok", "content-type": "application/json" },
        "body": "{}"
    }))
    .unwrap();
    assert_eq!(
        send(&client, direct_exit(), format!("{base}/wrong"), bad_path)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject missing Authorization on billing endpoint
    let no_auth: Transport = serde_json::from_value(json!({
        "operation": "marketingTouch",
        "headers": {}
    }))
    .unwrap();
    assert_eq!(
        send(
            &client,
            direct_exit(),
            format!("{base}/marketing/touch?seq=0"),
            no_auth
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // ClientConfigs and EdgeProbe allow unauthenticated GET
    let cfg: Transport = serde_json::from_value(json!({
        "operation": "clientConfigs",
        "headers": { "accept-encoding": "identity" }
    }))
    .unwrap();
    let resp = send(
        &client,
        direct_exit(),
        format!("{base}/client/configs?app_version=4.2.0&platform=win32-x64"),
        cfg,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let probe: Transport = serde_json::from_value(json!({
        "operation": "edgeProbe",
        "headers": {}
    }))
    .unwrap();
    let resp = send(
        &client,
        direct_exit(),
        format!("{base}/zcode-plan/billing/balance"),
        probe,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}
