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

/// Routes whose exits rotate (pool/proxy groups) are IP-scoped for free providers.
pub fn is_rotating_route(route: &str) -> bool {
    matches!(route, "surfshark" | "tor" | "psiphon" | "warp" | "proxy-pool")
}

/// No route exit is a stable IP on rotating pools, so a provider `Retry-After` must
/// not stall the request or poison the pool for hours; cap it so the next exit is tried.
pub fn clamp_rotating_wait(route: &str, status: u16, seconds: u64, pool_ready: usize) -> u64 {
    if is_rotating_route(route) && status == 429 {
        seconds.min(if pool_ready > 0 { 3 } else { 10 })
    } else {
        seconds
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_direct_wait_and_clamps_rotating_exit_waits() {
        assert_eq!(clamp_rotating_wait("direct", 429, 4343, 0), 4343);
        assert_eq!(clamp_rotating_wait("surfshark", 429, 4343, 9), 3);
        assert_eq!(clamp_rotating_wait("tor", 429, 4343, 0), 10);
        assert_eq!(clamp_rotating_wait("surfshark", 429, 2, 9), 2);
        assert_eq!(clamp_rotating_wait("surfshark", 503, 60, 9), 60);
        assert!(is_rotating_route("surfshark"));
        assert!(is_rotating_route("tor"));
        assert!(!is_rotating_route("direct"));
    }
}
