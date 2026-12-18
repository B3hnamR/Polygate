use super::handle;
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode},
};
use serde_json::Value;

fn headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "synthetic".parse().unwrap());
    headers
}

#[tokio::test]
async fn private_conversion_rejects_missing_or_incorrect_credentials() {
    for headers in [HeaderMap::new(), headers()] {
        let reply = handle("different", &headers, "chat", Body::from("invalid")).await;
        assert_eq!(reply.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn private_conversion_limits_body_and_marks_compatibility_cases() {
    for (body, expected) in [
        (
            vec![b' '; 8 * 1024 * 1024 + 1],
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (b"[]".to_vec(), StatusCode::BAD_REQUEST),
        (b"{".to_vec(), StatusCode::NO_CONTENT),
    ] {
        let reply = handle("synthetic", &headers(), "chat", Body::from(body)).await;
        assert_eq!(reply.status(), expected);
    }
}

#[tokio::test]
#[ignore = "requires the compatibility Bun runtime"]
async fn input_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/input-reference.test.ts"])
        .env("PG_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(dir.path().join("inputs.json")).unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(cases.len(), 22);
    for (i, c) in cases.into_iter().enumerate() {
        let kind = c["kind"].as_str().unwrap();
        let reply = handle(
            "synthetic",
            &headers(),
            kind,
            Body::from(c["body"].to_string()),
        )
        .await;
        assert_eq!(
            Some(u64::from(reply.status().as_u16())),
            c["status"].as_u64(),
            "case {i}"
        );
        assert_eq!(reply.headers()["cache-control"], "no-store");
        let body = to_bytes(reply.into_body(), 1024 * 1024).await.unwrap();
        let actual: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(actual, c["expected"], "case {i}");
    }
}

#[tokio::test]
async fn large_prompt_normalizes_without_losing_multibyte_text() {
    let prompt = "🌊".repeat(20000);
    let body = serde_json::json!({"model":"fixture","prompt":prompt});
    let reply = handle(
        "synthetic",
        &headers(),
        "completions",
        Body::from(body.to_string()),
    )
    .await;
    assert_eq!(reply.status(), StatusCode::OK);
    let output = to_bytes(reply.into_body(), 1024 * 1024).await.unwrap();
    let chat: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(chat["chat"]["messages"][0]["content"], prompt);
}
