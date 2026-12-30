//! Capture the final HTTP wait hint inside one dispatch. Internal retries replace stale hints.
use std::{cell::Cell, time::SystemTime};
tokio::task_local! {static WAIT:Cell<(u16,u64)>;}
// A failed local route lookup must not bill an upstream generation. Track
// actual compatible sends in the request task, separately from response hints.
tokio::task_local! {static DISPATCHED:Cell<Option<serde_json::Value>>;}
pub(super) async fn track_send<F: std::future::Future>(future: F) -> (F::Output, Option<serde_json::Value>) {
    DISPATCHED.scope(Cell::new(None), async {
        let out = future.await;
        (out, DISPATCHED.with(Cell::take))
    }).await
}

pub(super) fn sent(request: &reqwest::Request, body: &serde_json::Value) {
    // A catalog read is not a generation and cannot replace its billing evidence.
    if request.method() == reqwest::Method::POST {
        let _ = DISPATCHED.try_with(|v| v.set(Some(super::request_shape::outbound(request, body))));
    }
}

pub(super) fn response_headers(headers:&reqwest::header::HeaderMap){
    let _=DISPATCHED.try_with(|v|{
        if let Some(mut info)=v.take(){
            info["responseHeaders"]=super::request_shape::response_headers(headers);
            v.set(Some(info));
        }
    });
}

pub async fn observe<F: std::future::Future>(future: F) -> (F::Output, (u16, u64)) {
    WAIT.scope(Cell::default(), async {
        let out = future.await;
        (out, WAIT.with(Cell::get))
    })
    .await
}
pub fn received(status: u16, header: Option<&str>) {
    let _ = WAIT.try_with(|wait| {
        let seconds = header
            .map(str::trim)
            .and_then(|v| {
                v.parse::<u64>().ok().or_else(|| {
                    let d = httpdate::parse_http_date(v)
                        .ok()?
                        .duration_since(SystemTime::now())
                        .ok()?;
                    Some(d.as_secs() + u64::from(d.subsec_nanos() != 0))
                })
            })
            .unwrap_or(0);
        wait.set((status, seconds));
    });
}

/// A dispatch can report a different final status after an internal retry.
pub fn matching_wait(status: u16, (observed, seconds): (u16, u64)) -> u64 {
    if status == observed { seconds } else { 0 }
}

#[tokio::test]
async fn keeps_full_provider_wait_and_resets_it_on_a_later_response() {
    let (_, hint) = observe(async { received(429, Some("4343")); }).await;
    assert_eq!(matching_wait(429, hint), 4343);
    let (_, hint) = observe(async {
        received(429, Some("4343"));
        received(200, None);
    }).await;
    assert_eq!(matching_wait(429, hint), 0);
}

#[tokio::test]
async fn nested_observe_does_not_clobber_the_outer_retry_after() {
    let (_, outer) = observe(async {
        received(429, Some("321"));
        let (_, inner) = observe(async { received(200, None); }).await;
        assert_eq!(inner, (200, 0));
    }).await;
    assert_eq!(matching_wait(429, outer), 321);
}
