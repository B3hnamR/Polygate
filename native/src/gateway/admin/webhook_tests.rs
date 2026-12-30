use super::{list_notices, record_notice};
use crate::gateway::native_protocol_tests::fixture;
use axum::{Json, Router, http::StatusCode, routing::post};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    time::{Duration, timeout},
};

async fn receiver() -> (String, mpsc::UnboundedReceiver<Value>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/private-hook", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/private-hook",
            post(move |Json(v): Json<Value>| async move {
                tx.send(v).unwrap();
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/refuse",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, rx)
}

#[tokio::test]
async fn manual_webhook_waits_and_distinguishes_invalid_settings_from_private_delivery_errors() {
    let f = fixture().await;
    let send = |path: &str, val: Value| {
        f.client
            .post(format!("{}{path}", f.base))
            .bearer_auth("synthetic")
            .json(&val)
            .send()
    };
    let test = "/admin/notify/test";
    for body in [
        json!({}),
        json!({"webhookUrl":"ftp://localhost/h"}),
        json!({"webhookUrl":"invalid"}),
    ] {
        assert_eq!(send(test, body).await.unwrap().status(), 400);
    }
    let (url, mut rx) = receiver().await;
    assert_eq!(
        send(
            "/admin/notify/settings",
            json!({"webhookUrl":url,"minLevel":"error"})
        )
        .await
        .unwrap()
        .status(),
        200
    );
    assert_eq!(send(test, json!({})).await.unwrap().status(), 200);
    assert_eq!(rx.try_recv().unwrap()["event"], "test");
    let bad = send(
        test,
        json!({"webhookUrl":url.replace("private-hook","refuse")}),
    )
    .await
    .unwrap();
    assert_eq!(bad.status(), 502);
    assert!(
        bad.json::<Value>().await.unwrap()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("HTTP 500")
    );
    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let private = format!(
        "http://{}/secret-hook?token=private-token",
        unused.local_addr().unwrap()
    );
    drop(unused);
    let failed = send(test, json!({"webhookUrl":private})).await.unwrap();
    assert_eq!(failed.status(), 502);
    let body = failed.text().await.unwrap();
    assert!(!body.contains("secret-hook") && !body.contains("private-token"));
    assert_eq!(list_notices(&f.state_dir)["unread"], 1);
}

#[tokio::test]
async fn webhook_notice_delivery_filters_duplicates_masks_settings_and_tracks_unread() {
    let f = fixture().await;
    let send = |path: &str, val: Value| {
        f.client
            .post(format!("{}{path}", f.base))
            .bearer_auth("synthetic")
            .json(&val)
            .send()
    };
    let (url, mut rx) = receiver().await;
    assert_eq!(
        send(
            "/admin/notify/settings",
            json!({"webhookUrl":url,"minLevel":"warning"})
        )
        .await
        .unwrap()
        .status(),
        200
    );
    for now in [100, 101] {
        record_notice(
            &f.state_dir,
            "Route down",
            "Everything is cooling down",
            "error",
            "k1",
            60000,
            now,
        );
    }
    record_notice(
        &f.state_dir,
        "FYI",
        "Low priority",
        "info",
        "k2",
        60000,
        102,
    );
    let payload = timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(payload["text"].as_str().unwrap().contains("Route down"));
    assert!(
        timeout(Duration::from_millis(150), rx.recv())
            .await
            .is_err()
    );
    let state = f
        .client
        .get(format!("{}/admin/state", f.base))
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        state["settings"]["notify"]["webhookUrl"],
        "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}"
    );
    assert!(state["settings"].get("admin").is_none());
    assert_eq!(state["notices"], 2);
    let list = list_notices(&f.state_dir);
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    let id = &list["items"][0]["id"];
    assert_eq!(
        send("/admin/notifications/dismiss", json!({"ids":[id]}))
            .await
            .unwrap()
            .status(),
        200
    );
    let list = list_notices(&f.state_dir);
    assert_eq!(list["unread"], 1);
    assert!(
        !list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == *id)
    );
    assert_eq!(
        send("/admin/notifications/read", json!({}))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(list_notices(&f.state_dir)["unread"], 0);
}

#[tokio::test]
async fn detached_delivery_times_out_without_cancelling_the_next_call() {
    // No dashboard task or cancellation context. Leave an accepted request
    // unanswered and let the normal ten-second request deadline expire.
    let mut notifier = super::Notifier::new(0);
    notifier.client = reqwest::Client::builder().no_proxy().build().unwrap();
    let slow = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/silent", slow.local_addr().unwrap());
    let send = notifier.send_webhook(&url, "test", "title", "body", 1);
    let response = timeout(Duration::from_secs(15), async {
        let (result, _accepted) = tokio::join!(send, async { slow.accept().await.unwrap() });
        result
    })
    .await
    .unwrap();
    assert!(
        matches!(response, Err(super::WebhookError::Delivery(reason)) if reason=="Webhook timed out")
    );
    let (next, mut received) = receiver().await;
    assert!(
        notifier
            .send_webhook(&next, "test", "title", "body", 2)
            .await
            .unwrap()
    );
    assert_eq!(received.recv().await.unwrap()["title"], "title");
}
