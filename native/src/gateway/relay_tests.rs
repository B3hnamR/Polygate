use super::compatible::handle;
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use tokio::net::TcpListener;

#[tokio::test]
async fn relay_does_not_follow_redirect_or_forward_private_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/relay",
        get(|headers: HeaderMap| async move {
            assert_eq!(headers["x-relay-target"], "https://example.invalid:7777");
            assert_eq!(headers["x-relay-path"], "/v1/models?name=a%20b");
            assert_eq!(headers["x-relay-key"], "fixture-relay");
            assert_eq!(headers["authorization"], "Bearer provider");
            assert!(!headers.contains_key("x-pg-input"));
            (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", "/unexpected")],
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
    let bytes = serde_json::to_vec(&serde_json::json!({
        "exit":{"kind":"relay","url":format!("http://{address}/relay"),"key":"fixture-relay"},
        "url":"https://example.invalid:7777/v1/models?name=a%20b","token":"provider"
    }))
    .unwrap();
    let response = handle(&client, "fixture", &headers, Body::from(bytes))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(response.headers()["location"], "/unexpected");
    task.abort();
}
