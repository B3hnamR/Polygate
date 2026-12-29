use super::compatible::handle;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use tokio::net::TcpListener;

#[tokio::test]
async fn requires_secret_and_matches_endpoint_to_payload() {
    let client = reqwest::Client::new();
    let mut headers = HeaderMap::new();
    assert_eq!(
        handle(&client, "fixture", &headers, Body::empty())
            .await
            .unwrap_err(),
        StatusCode::NOT_FOUND
    );
    headers.insert("x-pg-input", "fixture".parse().unwrap());
    for bytes in [
        r#"{"url":"https://example.invalid/models"}"#,
        r#"{"exit":{"kind":"direct"},"url":"file:///models"}"#,
        r#"{"exit":{"kind":"direct"},"url":"https://example.invalid/chat/completions"}"#,
        r#"{"exit":{"kind":"direct"},"url":"https://example.invalid/models","chat":{}}"#,
        r#"{"exit":{"kind":"direct"},"url":"https://user@example.invalid/models"}"#,
        r#"{"exit":{"kind":"direct"},"url":"https://example.invalid/models","headers":{}}"#,
    ] {
        assert_eq!(
            handle(&client, "fixture", &headers, Body::from(bytes))
                .await
                .unwrap_err(),
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn compatible_chat_preserves_wire_body_status_and_retry_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, body: String| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic");
            assert!(!headers.contains_key("x-pg-input"));
            assert_eq!(body, r#"{"model":"a","value":2.00}"#);
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "5"), ("x-pg-upstream", "invalid")],
                "limit",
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
    let raw=r#"{"exit":{"kind":"direct"},"url":"http://HOST/v1/chat/completions","token":"synthetic","chat":{"model":"a","value":2.00}}"#.replace("HOST",&address.to_string());
    let result = handle(&client, "fixture", &headers, Body::from(raw))
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(result.headers()["retry-after"], "5");
    assert_eq!(result.headers()["x-pg-upstream"], "1");
    assert_eq!(
        to_bytes(result.into_body(), 1024).await.unwrap().as_ref(),
        b"limit"
    );
    task.abort();
}

#[tokio::test]
async fn selected_proxy_receives_absolute_target_and_no_bridge_secret() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().fallback(|uri: axum::http::Uri, headers: HeaderMap| async move {
        assert_eq!(uri.to_string(), "http://example.invalid/v1/models");
        assert_eq!(headers["authorization"], "Bearer synthetic");
        assert!(!headers.contains_key("x-pg-input"));
        "proxied"
    });
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "fixture".parse().unwrap());
    let bytes = serde_json::to_vec(&serde_json::json!({
        "exit":{"kind":"proxy","url":format!("http://{address}")},
        "url":"http://example.invalid/v1/models","token":"synthetic"
    }))
    .unwrap();
    let response = handle(&client, "fixture", &headers, Body::from(bytes))
        .await
        .unwrap();
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
        b"proxied"
    );
    task.abort();
}

#[tokio::test]
async fn pool_restores_two_loopback_proxies_and_uses_healthy_peer_after_refusal() {
    use super::proxy_pool::{ProxyPool, is_entry_usable};
    let pool = ProxyPool::default();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pool.json");
    let mut tasks = tokio::task::JoinSet::new();
    for (id, status, latency) in [
        ("first", StatusCode::FORBIDDEN, 10),
        ("second", StatusCode::OK, 20),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        pool.add(id, url.clone()).unwrap();
        pool.set_health(&url, "ready", latency, true, "", 0, 0, 100);
        let router = Router::new().fallback(move |uri: axum::http::Uri| async move {
            assert_eq!(uri.to_string(), "http://example.invalid/v1/models");
            (status, id)
        });
        tasks.spawn(async move { axum::serve(listener, router).await });
    }
    pool.save_to_file(&file).unwrap();
    let restored = ProxyPool::default();
    assert_eq!(restored.load_from_file(&file), 2);
    assert!(
        restored
            .list()
            .iter()
            .all(|p| is_entry_usable(p, true, 200))
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "fixture".parse().unwrap());
    for (id, status) in [("first", StatusCode::FORBIDDEN), ("second", StatusCode::OK)] {
        let exit = restored.select_fastest(200).unwrap();
        assert_eq!(exit.id, id);
        let request = serde_json::json!({
            "exit":{"kind":"proxy","url":exit.url},
            "url":"http://example.invalid/v1/models","token":"synthetic"
        });
        let response = handle(
            &client,
            "fixture",
            &headers,
            Body::from(request.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), status);
        let code = response.status().as_u16();
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(body.as_ref(), id.as_bytes());
        let (health, reason) = super::native_pool_funnel::classify_opencode_status(
            code, std::str::from_utf8(&body).unwrap(),
        );
        assert_eq!(health, if id == "first" { "blocked" } else { "ready" });
        if health != "ready" {
            restored.set_health(&exit.url, health, 10, false, &reason, 500, 0, 200);
        }
    }
    assert_eq!(restored.ready_count(201), 1);
    tasks.shutdown().await;
}

#[path = "compatible_loopback_tests.rs"]
mod compatible_loopback_tests;
