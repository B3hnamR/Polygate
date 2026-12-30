use super::compatible::handle;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::json;
use tokio::net::TcpListener;

#[tokio::test]
async fn forwards_mcp_sessions_without_the_parent_secret() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/mcp",
            post(|headers: HeaderMap, body: String| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                assert!(!headers.contains_key("x-pg-input"));
                assert_eq!(body, r#"{"id":1}"#);
                ([("mcp-session-id", "session1")], "ok")
            })
            .delete(|headers: HeaderMap| async move {
                assert_eq!(headers["mcp-session-id"], "session1");
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/events",
            get(|| async { ([("content-type", "text/event-stream")], "data: hi\n\n") }),
        )
        .route(
            "/redirect",
            get(|| async {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [("location", "https://elsewhere.invalid/mcp")],
                )
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "fixture".parse().unwrap());
    for (method, path, status, text) in [
        ("POST", "mcp", 200, "ok"),
        ("DELETE", "mcp", 204, ""),
        ("GET", "events", 200, "data: hi\n\n"),
        ("GET", "redirect", 502, ""),
        ("PUT", "mcp", 400, ""),
    ] {
        let body=json!({"exit":{"kind":"direct"},"url":format!("http://{address}/{path}"),
          "mcp":{"method":method,"headers":{"authorization":"Bearer fixture","x-pg-input":"drop","mcp-session-id":"session1"},
            "body":(method=="POST").then_some(r#"{"id":1}"#)}}).to_string();
        let reply = handle(&client, "fixture", &headers, Body::from(body)).await;
        if status >= 400 {
            assert_eq!(reply.err().unwrap().as_u16(), status);
        } else {
            let reply = reply.unwrap();
            assert_eq!(reply.status().as_u16(), status);
            if method == "POST" {
                assert_eq!(reply.headers()["mcp-session-id"], "session1");
            }
            assert_eq!(
                to_bytes(reply.into_body(), 1024).await.unwrap().as_ref(),
                text.as_bytes()
            );
        }
    }
    task.abort();
}

#[tokio::test]
async fn selected_mcp_proxy_carries_events_and_shutdown_without_direct_replay() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dest = format!("http://{}/events", target.local_addr().unwrap());
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = Router::new().fallback(move |method: axum::http::Method, headers: HeaderMap| {
        let i = seen.fetch_add(1, Ordering::SeqCst);
        async move {
            assert_eq!(headers["mcp-session-id"], "abc");
            assert!(!headers.contains_key("x-pg-input"));
            assert_eq!(method.as_str(), ["GET", "DELETE", "GET"][i]);
            (
                if i == 1 {
                    StatusCode::NO_CONTENT
                } else if i == 2 {
                    StatusCode::BAD_GATEWAY
                } else {
                    StatusCode::OK
                },
                [
                    ("content-type", "text/event-stream"),
                    ("mcp-session-id", "abc"),
                ],
                if i == 0 { "data: ok\n\n" } else { "" },
            )
        }
    });
    let server = tokio::spawn(async move { axum::serve(proxy, app).await.unwrap() });
    let client = super::gateway_client().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "synthetic".parse().unwrap());
    for (kind, method, status) in [
        ("proxy", "GET", 200),
        ("relay", "GET", 400),
        ("proxy", "DELETE", 204),
        ("proxy", "GET", 502),
    ] {
        let body = json!({"exit":{"kind":kind,"url":address},"url":dest,"mcp":{"method":method,"headers":{"mcp-session-id":"abc"}}});
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            handle(&client, "synthetic", &headers, Body::from(body.to_string())),
        )
        .await
        .unwrap();
        if kind == "relay" {
            assert_eq!(reply.err().unwrap(), StatusCode::BAD_REQUEST);
            continue;
        }
        let reply = reply.unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(reply.headers()["mcp-session-id"], "abc");
        if status == 200 {
            assert_eq!(
                to_bytes(reply.into_body(), 1024).await.unwrap(),
                "data: ok\n\n"
            );
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(75), target.accept())
            .await
            .is_err()
    );
    server.abort();
}
