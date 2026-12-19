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
