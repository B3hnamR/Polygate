//! Capture the final HTTP wait hint inside one dispatch. Internal retries replace stale hints.
use std::{cell::Cell, time::SystemTime};
tokio::task_local! {static WAIT:Cell<(u16,u64)>;}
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
