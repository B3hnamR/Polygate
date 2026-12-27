use super::compatible_exit::Exit;
use super::relay_deploy_http::{Transport, send};
use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode},
    routing::any,
};
use serde_json::json;
use tokio::net::TcpListener;

fn direct_exit() -> Exit {
    serde_json::from_value(json!({ "kind": "direct" })).unwrap()
}

#[tokio::test]
async fn relay_deploy_http_validates_platforms_base64_multipart_and_verify() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        let method = req.method().to_string();
        let path = req.uri().path().to_owned();
        let ct = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": method,
                "path": path,
                "content_type": ct,
                "has_auth": headers.contains_key("authorization"),
                "has_relay_key": headers.contains_key("x-relay-key"),
                "body": String::from_utf8_lossy(&body).into_owned(),
            })),
        )
    }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // Vercel GET projects
    let vercel: Transport = serde_json::from_value(json!({
        "operation": "platformApi",
        "method": "GET",
        "headers": { "authorization": "Bearer vc-tok" }
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/v9/projects/my-relay"),
        vercel,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["has_auth"], true);

    // Netlify PUT base64 zip
    let netlify: Transport = serde_json::from_value(json!({
        "operation": "platformApi",
        "method": "PUT",
        "headers": { "authorization": "Bearer nf-tok", "content-type": "application/octet-stream" },
        "bodyBase64": "emlwZGF0YQ=="
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/api/v1/deploys/d1/functions/relay?runtime=js"),
        netlify,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["body"], "zipdata");

    // Cloudflare PUT multipart worker upload
    let cf: Transport = serde_json::from_value(json!({
        "operation": "platformApi",
        "method": "PUT",
        "headers": { "authorization": "Bearer cf-tok" },
        "multipart": [
            { "name": "metadata", "contentType": "application/json", "value": "{\"main_module\":\"worker.js\"}" },
            { "name": "worker.js", "filename": "worker.js", "contentType": "application/javascript+module", "value": "export default {};" }
        ]
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/client/v4/accounts/0123456789abcdef0123456789abcdef/workers/scripts/r1"),
        cf,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert!(
        data["content_type"]
            .as_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=----PolyGateForm")
    );
    assert!(
        data["body"]
            .as_str()
            .unwrap()
            .contains("export default {};")
    );

    // RelayVerify GET with x-relay-key
    let ping: Transport = serde_json::from_value(json!({
        "operation": "relayVerify",
        "headers": { "x-relay-key": "rk-1", "x-relay-control": "ping" }
    }))
    .unwrap();
    let data: serde_json::Value = send(&client, direct_exit(), format!("{base}/"), ping)
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(data["has_relay_key"], true);

    // Reject disallowed platform path
    let bad_path: Transport = serde_json::from_value(json!({
        "operation": "platformApi",
        "method": "GET",
        "headers": { "authorization": "Bearer x" }
    }))
    .unwrap();
    assert_eq!(
        send(&client, direct_exit(), format!("{base}/evil"), bad_path)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject missing x-relay-key on verify
    let bad_verify: Transport = serde_json::from_value(json!({
        "operation": "relayVerify",
        "headers": { "x-relay-control": "ping" }
    }))
    .unwrap();
    assert_eq!(
        send(&client, direct_exit(), format!("{base}/"), bad_verify)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}
