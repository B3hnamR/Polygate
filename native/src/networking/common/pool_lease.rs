//! RAII in-flight leases that keep draining tunnel exits alive.
//! Each pool compiles this against its own runtime, never a shared global pool.
use super::runtime;

/// RAII lease that keeps a demoted/draining tunnel alive until its response body ends.
pub struct ExitLease {
    region: String,
    epoch: u64,
}

impl Drop for ExitLease {
    fn drop(&mut self) {
        release_in_flight(&self.region, self.epoch);
    }
}

pub fn lease_exit(region: &str) -> Option<ExitLease> {
    let mut rt = runtime().lock().ok()?;
    let node = rt.nodes.get_mut(region)?;
    node.in_flight = node.in_flight.saturating_add(1);
    Some(ExitLease {
        region: region.to_owned(),
        epoch: rt.epoch,
    })
}

fn release_in_flight(region: &str, epoch: u64) {
    if let Ok(mut rt) = runtime().lock()
        && rt.epoch == epoch
        && let Some(node) = rt.nodes.get_mut(region)
    {
        node.in_flight = node.in_flight.saturating_sub(1);
    }
}

struct LeasedStream<S> {
    inner: S,
    _lease: ExitLease,
}

impl<S: futures_util::Stream + Unpin> futures_util::Stream for LeasedStream<S> {
    type Item = S::Item;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Wraps an upstream response body so the pool sees the exit as in-flight until the
/// body is fully consumed or the client disconnects.
pub fn lease_body(body: axum::body::Body, region: &str) -> axum::body::Body {
    let Some(lease) = lease_exit(region) else {
        return body;
    };
    axum::body::Body::from_stream(LeasedStream {
        inner: body.into_data_stream(),
        _lease: lease,
    })
}
