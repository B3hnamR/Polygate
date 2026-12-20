use super::compatible_exit::Exit;
use super::freebuff_control_http::{Transport, send};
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
async fn freebuff_control_http_validates_ads_auth_extras_device_and_workspace() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": req.method().to_string(),
                "path": req.uri().path_and_query().map(|p| p.as_str().to_owned()).unwrap_or_default(),
                "has_auth": headers.contains_key("authorization"),
                "has_cookie": headers.contains_key("cookie"),
                "has_device_token": headers.contains_key("x-freebuff-device-token"),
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

    // Unauth CLI code POST + status GET with query
    let cli_code: Transport = serde_json::from_value(json!({
        "operation": "cliCode",
        "headers": { "content-type": "application/json" },
        "body": "{\"fingerprintId\":\"fp-1\"}"
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/api/auth/cli/code"),
        cli_code,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["has_auth"], false);

    let cli_status: Transport = serde_json::from_value(json!({
        "operation": "cliStatus",
        "headers": {}
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/api/auth/cli/status?fingerprintId=fp-1"),
        cli_status,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "GET");

    // Extras GET with query & bearer + x-codebuff-api-key
    let extras: Transport = serde_json::from_value(json!({
        "operation": "extrasGet",
        "headers": {
            "authorization": "Bearer fb-tok",
            "x-codebuff-api-key": "fb-tok",
            "x-fb-timezone": "UTC",
            "x-freebuff-env": "desktop"
        }
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/api/v1/me?fields=id,email"),
        extras,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["has_auth"], true);

    // Device events GET requires authorization and accepts x-freebuff-device-token
    let dev_ev: Transport = serde_json::from_value(json!({
        "operation": "deviceEvents",
        "headers": {
            "authorization": "Bearer fb-tok",
            "x-freebuff-device-token": "dt-1",
            "accept": "application/x-ndjson"
        }
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/api/v1/cloud/device-execution/sess-1/events"),
        dev_ev,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["has_device_token"], true);

    // Workspace stream GET requires cookie
    let ws_stream: Transport = serde_json::from_value(json!({
        "operation": "workspaceStream",
        "headers": {
            "cookie": "fb=1",
            "x-freebuff-client": "desktop"
        }
    }))
    .unwrap();
    let data: serde_json::Value = send(
        &client,
        direct_exit(),
        format!("{base}/api/workspace/cloud/runs/run-1/stream?after=0"),
        ws_stream,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["has_cookie"], true);

    // Reject missing cookie on workspace send
    let ws_bad: Transport = serde_json::from_value(json!({
        "operation": "workspaceSend",
        "headers": { "content-type": "application/json" },
        "body": "{}"
    }))
    .unwrap();
    assert_eq!(
        send(
            &client,
            direct_exit(),
            format!("{base}/api/workspace/cloud/sends"),
            ws_bad
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject disallowed path on extrasPost
    let ext_bad: Transport = serde_json::from_value(json!({
        "operation": "extrasPost",
        "headers": { "authorization": "Bearer fb-tok", "content-type": "application/json" },
        "body": "{}"
    }))
    .unwrap();
    assert_eq!(
        send(
            &client,
            direct_exit(),
            format!("{base}/api/v1/evil"),
            ext_bad
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}
