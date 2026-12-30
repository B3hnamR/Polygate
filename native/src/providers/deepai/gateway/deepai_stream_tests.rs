use super::*;
use crate::gateway::pool_coordinator::{PoolAccount, PoolCoordinator};
use axum::body::to_bytes;

fn pool() -> PoolCoordinator {
    let pool = PoolCoordinator::new(Default::default());
    pool.upsert(PoolAccount {
        id: "test".into(),
        access_token: "fixture".into(),
        refresh_token: None,
        expires_at_ms: None,
        credits: None,
        paused: false,
        disabled: false,
        exceeded: false,
        cooldown_until_ms: 0,
        last_used_ms: 0,
        in_flight: 0,
        fail_count: 1,
    });
    pool
}

async fn inspect(pool: &PoolCoordinator, raw: &str) -> Result<Body, StreamReject> {
    let bytes = futures_util::stream::iter(
        raw.as_bytes()
            .to_vec()
            .into_iter()
            .map(|b| Ok::<_, std::io::Error>(Bytes::from(vec![b]))),
    );
    let response = axum::http::Response::builder()
        .header("content-type", "text/event-stream")
        .header("content-length", raw.len())
        .body(reqwest::Body::wrap_stream(bytes))
        .unwrap();
    inspect_and_stream(
        response.into(),
        "fixture".into(),
        true,
        pool.acquire_only("test", 100).unwrap(),
        100,
    )
    .await
}

const DELTA: &str =
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello 🌊\"}\r\n\r\n";
const COMPLETE: &str = "data: {\"type\":\"response.completed\"}\n\n";
const FAIL: &str = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"provider failed\"}}}\r\n\r\n";

#[tokio::test]
async fn deepai_sse_only_reports_real_completion_and_preserves_utf8() {
    use axum::response::IntoResponse;
    for (input, completed) in [
        (format!("data: \n\n{DELTA}{COMPLETE}data: [DONE]\n\n"), true),
        (COMPLETE.into(), true),
        (format!("{DELTA}{FAIL}data: [DONE]\n\n"), false),
        (DELTA.into(), false),
        (DELTA.trim().into(), false),
    ] {
        let pool = pool();
        let reply = inspect(&pool, &input).await.ok().unwrap().into_response();
        assert!(!reply.headers().contains_key(header::CONTENT_LENGTH));
        let out =
            String::from_utf8(to_bytes(reply.into_body(), 65536).await.unwrap().to_vec()).unwrap();
        assert_eq!(out.matches("[DONE]").count(), usize::from(completed));
        assert_eq!(out.contains(r#""finish_reason":"stop""#), completed);
        assert_eq!(out.contains("hello 🌊"), input.contains("hello"));
        assert_eq!(
            out.contains("provider failed"),
            input.contains("response.failed")
        );
        assert_eq!(pool.in_flight_total(), 0);
        assert_eq!(
            pool.test_account("test").unwrap().fail_count == 0,
            completed
        );
    }
}

#[tokio::test]
async fn deepai_rejects_early_failure_and_cancellation_does_not_clear_history() {
    let pool = pool();
    drop(inspect(&pool, DELTA).await.ok().unwrap());
    assert_eq!(pool.in_flight_total(), 0);
    assert_eq!(pool.test_account("test").unwrap().fail_count, 1);
    let (status, error, lease) = *inspect(&pool, &format!("data: \n\n{FAIL}data: [DONE]\n\n"))
        .await
        .err()
        .unwrap();
    assert_eq!(status, 502);
    assert!(error.contains("provider failed"));
    lease.finish_fail(status, false, 0, 100);
    assert_eq!(pool.in_flight_total(), 0);
    assert!(pool.test_account("test").unwrap().fail_count > 1);
}
