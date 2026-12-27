//! A tunnel owns one reference. Each request holds another until its body drops.
//! A replacement tunnel gets fresh ownership even if its region and port repeat.
use std::sync::Arc;

#[derive(Default)]
pub struct Leases(Arc<()>);

impl Leases {
    pub fn count(&self) -> usize {
        Arc::strong_count(&self.0) - 1
    }

    pub fn acquire(&self) -> ExitLease {
        ExitLease(self.0.clone())
    }
}

pub struct ExitLease(Arc<()>);

struct LeasedStream<S> {
    inner: S,
    _lease: Arc<()>,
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

impl ExitLease {
    pub fn wrap(self, body: axum::body::Body) -> axum::body::Body {
        axum::body::Body::from_stream(LeasedStream {
            inner: body.into_data_stream(),
            _lease: self.0,
        })
    }
}

#[test]
fn old_response_drop_cannot_decrement_a_reconnected_tunnel() {
    let mut slot = Leases::default();
    let old = slot.acquire().wrap(axum::body::Body::empty());
    assert_eq!(slot.count(), 1);
    slot = Leases::default();
    let current = slot.acquire();
    drop(old);
    assert_eq!(slot.count(), 1);
    drop(current);
    assert_eq!(slot.count(), 0);
}
