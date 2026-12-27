use super::super::native_retry::{observe, received};
use super::*;
use CanaryVerdict::*;

#[tokio::test]
async fn unrelated_status_and_retry_after_never_confirm_a_limit() {
    for status in [400, 401, 403, 404, 410, 429, 500, 502, 503] {
        let (verdict, original) = observe(async {
            received(429, Some("7200"));
            verify_result(Duration::from_secs(1), async {
                received(status, Some("30"));
                Ok(Sent::Refused(status, "Model capacity unavailable".into()))
            })
            .await
        })
        .await;
        assert_eq!(verdict, Unknown);
        assert_eq!(original, (429, 7200));
    }
}

#[tokio::test]
async fn missing_failed_and_stalled_probes_are_inconclusive() {
    let wait = Duration::from_millis(20);
    assert_eq!(
        verify_result(wait, async { Err("offline".into()) }).await,
        Unknown
    );
    assert_eq!(
        verify_result(wait, async { Ok(Sent::Refused(429, String::new())) }).await,
        Unknown
    );
    let stalled = async {
        received(429, Some("7200"));
        std::future::pending().await
    };
    let bounded = tokio::time::timeout(Duration::from_secs(1), verify_result(wait, stalled)).await;
    assert_eq!(bounded.unwrap(), Unknown);
}

#[tokio::test]
async fn confirmation_needs_bounded_positive_evidence() {
    let check = |text| {
        verify_result(Duration::from_secs(1), async move {
            Ok(Sent::Refused(429, text))
        })
    };
    assert_eq!(check("FreeUsageLimitError".into()).await, Exhausted);
    assert_eq!(
        check("x".repeat(2100) + "FreeUsageLimitError").await,
        Unknown
    );
    assert_eq!(
        check(r#"{"scope":"account","message":"Free usage limit reached"}"#.into()).await,
        Unknown
    );
    assert_eq!(
        verify_result(Duration::from_secs(1), async {
            Ok(Sent::Stream(Body::from("OK"), None))
        })
        .await,
        Clean
    );
}
