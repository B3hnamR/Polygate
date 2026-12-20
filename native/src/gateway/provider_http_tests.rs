use super::compatible_exit::Exit;
use super::{qwenwork_http, workbuddy_http};
use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode},
    routing::any,
};
use serde_json::json;
use tokio::net::TcpListener;

async fn spawn_echo() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        let method = req.method().to_string();
        let path = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_default();
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": method,
                "path": path,
                "has_auth": headers.contains_key("authorization"),
                "has_refresh": headers.contains_key("x-refresh-token"),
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
async fn qwenwork_and_workbuddy_http_validate_operations_and_headers() {
    let base = spawn_echo().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // QwenWork account context GET with query
    let qt: qwenwork_http::Transport = serde_json::from_value(json!({
        "operation": "accountContext",
        "headers": { "authorization": "Bearer tok", "user-agent": "qoderwork/2.1.0" }
    }))
    .unwrap();
    let resp = qwenwork_http::send(
        &client,
        direct_exit(),
        format!("{base}/api/v1/adapter/user/account-context?include=user,plan,quota"),
        qt,
    )
    .await
    .unwrap();
    let data: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["has_auth"], true);

    // Reject missing auth on QwenWork balance
    let q_no_auth: qwenwork_http::Transport = serde_json::from_value(json!({
        "operation": "userBalance",
        "headers": {}
    }))
    .unwrap();
    assert_eq!(
        qwenwork_http::send(
            &client,
            direct_exit(),
            format!("{base}/api/v1/adapter/user/balance"),
            q_no_auth
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // WorkBuddy token refresh POST requires both authorization and x-refresh-token
    let wt: workbuddy_http::Transport = serde_json::from_value(json!({
        "operation": "tokenRefresh",
        "headers": {
            "content-type": "application/json",
            "x-domain": "www.codebuddy.ai",
            "authorization": "Bearer tok",
            "x-refresh-token": "ref"
        },
        "body": "{}"
    }))
    .unwrap();
    let resp = workbuddy_http::send(
        &client,
        direct_exit(),
        format!("{base}/v2/plugin/auth/token/refresh"),
        wt,
    )
    .await
    .unwrap();
    let data: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["has_refresh"], true);

    // Reject WorkBuddy refresh missing x-refresh-token
    let w_bad: workbuddy_http::Transport = serde_json::from_value(json!({
        "operation": "tokenRefresh",
        "headers": { "authorization": "Bearer tok" },
        "body": "{}"
    }))
    .unwrap();
    assert_eq!(
        workbuddy_http::send(
            &client,
            direct_exit(),
            format!("{base}/v2/plugin/auth/token/refresh"),
            w_bad
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject unexpected header on WorkBuddy
    let w_hdr: workbuddy_http::Transport = serde_json::from_value(json!({
        "operation": "config",
        "headers": { "authorization": "Bearer tok", "x-evil": "1" }
    }))
    .unwrap();
    assert_eq!(
        workbuddy_http::send(&client, direct_exit(), format!("{base}/v3/config"), w_hdr)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}
