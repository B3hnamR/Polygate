//! Replay sanitized request shapes from the worker fixtures through the real host.
use super::compatible::handle;
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;

#[derive(Deserialize)]
struct Shape {
    path: String,
    operation: String,
    fields: Vec<String>,
    gzip: bool,
    body: bool,
}

async fn check(method: Method, uri: Uri, headers: HeaderMap) -> StatusCode {
    let expected = match uri.path() {
        "/api/v1/freebuff/session" => matches!(method, Method::GET | Method::POST | Method::DELETE),
        "/api/v1/freebuff/session/attempt" => method == Method::DELETE,
        "/api/v1/freebuff/session/admission"
        | "/api/v1/freebuff/session/reuse"
        | "/api/v1/agent-runs"
        | "/api/v1/chat/completions"
        | "/api/chat/stream" => method == Method::POST,
        "/api/v1/freebuff/models"
        | "/api/web/freebuff-session"
        | "/api/auth/session"
        | "/api/web/usage-summary"
        | "/api/chat/threads" => method == Method::GET,
        path if path.starts_with("/api/chat/threads/") => method == Method::DELETE,
        _ => false,
    };
    assert!(expected);
    let bearer = uri.path().starts_with("/api/v1/");
    assert_eq!(headers.contains_key("authorization"), bearer);
    assert_eq!(headers.contains_key("cookie"), !bearer);
    assert!(!headers.contains_key("x-pg-input"));
    StatusCode::NO_CONTENT
}

#[tokio::test]
#[ignore = "requires the compatibility Bun runtime"]
async fn freebuff_transport_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./tests/freebuff-transport.test.ts"])
        .env("PG_FREEBUFF_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let shapes = std::fs::read_to_string(dir.path().join("freebuff.ndjson")).unwrap();
    replay(&shapes).await;
}

#[tokio::test]
async fn offline_freebuff_shapes() {
    replay(include_str!("../../../../fixtures/parity/freebuff.ndjson")).await;
}

async fn replay(shapes: &str) {
    assert_eq!(shapes.lines().count(), 22);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().fallback(check);
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "synthetic".parse().unwrap());
    for line in shapes.lines() {
        let shape: Shape = serde_json::from_str(line).unwrap();
        assert!(shape.path.starts_with("/api/"));
        let mut fields = json!({});
        for key in shape.fields {
            let value = if key == "content-type" {
                "application/json"
            } else {
                "example"
            };
            fields[&key] = json!(value);
        }
        let mut frame = json!({"url":format!("http://{address}{}",shape.path),"exit":{"kind":"direct"},
            "freebuff":{"operation":shape.operation,"headers":fields,"gzip":shape.gzip}});
        if shape.body {
            frame["chat"] = json!({});
        }
        let result = handle(
            &client,
            "synthetic",
            &headers,
            Body::from(frame.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(result.status(), StatusCode::NO_CONTENT, "{line}");
    }
    task.abort();
}
