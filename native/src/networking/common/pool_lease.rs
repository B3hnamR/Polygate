//! Shared response lifetime tracking. Each tunnel engine owns its runtime.
use std::sync::Mutex;

pub trait Pool: Send + 'static {
    fn slot(&mut self, region: &str) -> Option<(u64, &mut usize)>;
}

pub struct ExitLease<P: Pool> {
    pool: &'static Mutex<P>,
    region: String,
    epoch: u64,
}

impl<P: Pool> Drop for ExitLease<P> {
    fn drop(&mut self) {
        if let Ok(mut pool) = self.pool.lock()
            && let Some((epoch, count)) = pool.slot(&self.region)
            && epoch == self.epoch
        {
            *count = count.saturating_sub(1);
        }
    }
}

pub fn lease_exit<P: Pool>(pool: &'static Mutex<P>, region: &str) -> Option<ExitLease<P>> {
    let mut rt = pool.lock().ok()?;
    let (epoch, count) = rt.slot(region)?;
    *count = count.saturating_add(1);
    Some(ExitLease {
        pool,
        region: region.to_owned(),
        epoch,
    })
}

struct LeasedStream<S, P: Pool> {
    inner: S,
    _lease: ExitLease<P>,
}

impl<P: Pool, S: futures_util::Stream + Unpin> futures_util::Stream for LeasedStream<S, P> {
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
pub fn lease_body<P: Pool>(
    pool: &'static Mutex<P>,
    body: axum::body::Body,
    region: &str,
) -> axum::body::Body {
    let Some(lease) = lease_exit(pool, region) else {
        return body;
    };
    axum::body::Body::from_stream(LeasedStream {
        inner: body.into_data_stream(),
        _lease: lease,
    })
}
