use super::*;
use axum::{body::to_bytes, http::Response as HttpResponse};
use serde_json::Value;

async fn fixture(format: Format, marker: &str, body: &'static str) -> Result<Response, StatusCode> {
    let worker = HttpResponse::builder()
        .header("x-pg-reply", marker)
        .header("x-polygate-model", "demo/a")
        .header("x-polygate-route", "direct")
        .header("connection", "keep-alive")
        .header("content-length", body.len().to_string())
        .body(body)
        .unwrap();
    let headers = worker.headers().clone();
    convert(format, worker.into(), headers).await
}

async fn read(reply: Response) -> String {
    for name in ["x-pg-reply", "connection", "content-length"] {
        assert!(!reply.headers().contains_key(name));
    }
    assert_eq!(reply.headers()["x-polygate-route"], "direct");
    let bytes = to_bytes(reply.into_body(), 8192).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn collected_envelope_is_not_exposed() {
    let body = r#"{"chat":{"id":"a","choices":[{"message":{"content":"hi"}}]},"model":"demo/a"}"#;
    let reply = fixture(Format::Responses, "collected", body).await.unwrap();
    let value: Value = serde_json::from_str(&read(reply).await).unwrap();
    assert_eq!(value["id"], "resp_a");
    assert_eq!(value["output"][0]["content"][0]["text"], "hi");
    assert!(value.get("chat").is_none());
}

#[tokio::test]
async fn concurrent_streams_keep_independent_decoder_state() {
    async fn relay(body: &'static str) -> String {
        let reply = fixture(Format::Completions, "completion-stream", body)
            .await
            .unwrap();
        read(reply).await
    }
    let (a, b) = tokio::join!(
        relay("data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\ndata: [DONE]\n\n"),
        relay("data: {\"error\":{\"message\":\"second\"}}\n\n")
    );
    assert!(a.contains("text_completion") && a.contains("first") && !a.contains("second"));
    assert!(b.contains("second") && !b.contains("first") && !b.contains("[DONE]"));
}

#[tokio::test]
async fn malformed_and_mismatched_envelopes_fail_closed() {
    for (marker, body) in [
        ("other", "{}"),
        ("completion-stream", ""),
        ("collected", "invalid"),
        ("collected", r#"{"model":"demo/a","chat":null}"#),
    ] {
        assert_eq!(
            fixture(Format::Anthropic, marker, body).await.err(),
            Some(StatusCode::BAD_GATEWAY)
        );
    }
}
