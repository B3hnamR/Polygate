//! RAII in-flight leases that keep draining Psiphon pool exits alive.
use super::runtime;

/// RAII lease that keeps a demoted/draining tunnel alive until its response body ends.
pub struct ExitLease {
    region: Option<String>,
}

impl Drop for ExitLease {
    fn drop(&mut self) {
        if let Some(region) = self.region.take() {
            release_in_flight(&region);
        }
    }
}

pub fn lease_exit(region: &str) -> Option<ExitLease> {
    let mut rt = runtime().lock().ok()?;
    let node = rt.nodes.get_mut(region)?;
    node.in_flight = node.in_flight.saturating_add(1);
    Some(ExitLease {
        region: Some(region.to_owned()),
    })
}

fn release_in_flight(region: &str) {
    if let Ok(mut rt) = runtime().lock()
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
