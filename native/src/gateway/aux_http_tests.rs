use super::aux_http::{Transport, send};
use super::compatible_exit::Exit;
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
async fn aux_http_validates_acme_webhook_trace_and_rejects_public_insecure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": req.method().to_string(),
                "ua": headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or(""),
                "ct": headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or(""),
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

    // Webhook POST JSON
    let wh: Transport = serde_json::from_value(json!({
        "operation": "webhook",
        "method": "POST",
        "headers": { "content-type": "application/json" },
        "body": "{\"text\":\"hi\"}"
    }))
    .unwrap();
    let data: serde_json::Value = send(&client, direct_exit(), format!("{base}/hook"), wh)
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["ct"], "application/json");

    // ACME POST jose+json
    let acme: Transport = serde_json::from_value(json!({
        "operation": "acme",
        "method": "POST",
        "headers": { "content-type": "application/jose+json" },
        "body": "{}"
    }))
    .unwrap();
    let data: serde_json::Value = send(&client, direct_exit(), format!("{base}/acme"), acme)
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(data["ct"], "application/jose+json");

    // WarpTrace GET with curl user-agent
    let trace: Transport = serde_json::from_value(json!({
        "operation": "warpTrace",
        "headers": { "user-agent": "curl/8.0" }
    }))
    .unwrap();
    let data: serde_json::Value = send(&client, direct_exit(), format!("{base}/trace"), trace)
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(data["ua"], "curl/8.0");

    // Reject insecureLoopback on non-loopback host
    let bad_tls: Transport = serde_json::from_value(json!({
        "operation": "acme",
        "method": "GET",
        "insecureLoopback": true
    }))
    .unwrap();
    assert_eq!(
        send(
            &client,
            direct_exit(),
            "https://acme-v02.api.letsencrypt.org/directory".to_owned(),
            bad_tls
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject disallowed header on publicIpTrace
    let bad_hdr: Transport = serde_json::from_value(json!({
        "operation": "publicIpTrace",
        "headers": { "authorization": "Bearer leak" }
    }))
    .unwrap();
    assert_eq!(
        send(&client, direct_exit(), format!("{base}/ip"), bad_hdr)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}
