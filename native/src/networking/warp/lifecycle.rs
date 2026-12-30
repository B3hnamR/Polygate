//! Keep a late setup, monitor or process exit from owning a replacement tunnel.
use super::*;
use tokio::sync::oneshot;

pub(super) fn publication() -> std::sync::MutexGuard<'static, ()> {
    static WRITE: Mutex<()> = Mutex::new(());
    WRITE.lock().unwrap_or_else(|e| e.into_inner())
}

impl WarpState {
    pub(super) fn stop(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        self.busy = false;
        for (_, mut tunnel) in self.tunnels.drain() {
            if let Some(mut process) = tunnel.child.take() {
                let _ = process.start_kill();
            }
        }
        self.rr = 0;
        self.egress = None;
        self.state = "disconnected".into();
    }

    fn remove_exited(&mut self, epoch: u64, port: u16) -> bool {
        if epoch != self.epoch || self.tunnels.remove(&port).is_none() {
            return false;
        }
        self.egress = self.tunnels.values().find_map(|t| t.egress.clone());
        if self.tunnels.is_empty() && !self.busy {
            self.state = "error".into();
            self.last_error = "WARP stopped responding. Reconnect WARP.".into();
        }
        true
    }
}

/// Cancellation wins even if a registration or readiness result is also ready.
/// Dropping the worker future releases its kill-on-drop child.
pub(super) async fn stage<T>(
    cancelled: &mut oneshot::Receiver<()>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _=cancelled=>None,
        result=work=>Some(result)
    }
}

pub(super) struct Setup(u64);
impl Setup {
    pub(super) fn begin(fresh: bool) -> Option<(Self, oneshot::Receiver<()>)> {
        let mut rt = runtime().lock().ok()?;
        Self::claim(&mut rt, fresh)
    }

    fn claim(rt: &mut WarpState, fresh: bool) -> Option<(Self, oneshot::Receiver<()>)> {
        if rt.busy {
            return None;
        }
        if fresh {
            rt.stop();
        }
        let (tx, rx) = oneshot::channel();
        rt.cancel = Some(tx);
        rt.busy = true;
        rt.last_error.clear();
        rt.state = "connecting".into();
        Some((Self(rt.epoch), rx))
    }
    pub(super) fn owns(&self, rt: &WarpState) -> bool {
        rt.busy && rt.epoch == self.0
    }
    pub(super) fn current(&self) -> bool {
        runtime().lock().is_ok_and(|rt| self.owns(&rt))
    }
    fn finish(&self, rt: &mut WarpState) {
        if self.owns(rt) {
            rt.busy = false;
            rt.cancel = None;
            if rt.state == "connecting" {
                rt.state = if rt.tunnels.is_empty() {
                    "disconnected"
                } else {
                    "connected"
                }
                .into();
            }
        }
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        if let Ok(mut rt) = runtime().lock() {
            self.finish(&mut rt);
        }
    }
}

#[derive(Default)]
struct Watch {
    misses: u8,
}
impl Watch {
    fn observe(&mut self, healthy: bool) -> bool {
        self.misses = if healthy {
            0
        } else {
            self.misses.saturating_add(1)
        };
        self.misses == 3
    }
}

pub(super) fn monitor(epoch: u64, port: u16) {
    tokio::spawn(async move {
        let mut watch = Watch::default();
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            if !runtime()
                .lock()
                .is_ok_and(|rt| rt.epoch == epoch && rt.tunnels.contains_key(&port))
            {
                return;
            }
            let healthy = socks5_alive(port, 1500).await;
            let Ok(mut rt) = runtime().lock() else { return };
            if rt.epoch != epoch {
                return;
            }
            let Some(process) = rt.tunnels.get_mut(&port).and_then(|t| t.child.as_mut()) else {
                return;
            };
            if matches!(process.try_wait(), Ok(Some(_))) {
                rt.remove_exited(epoch, port);
                return;
            }
            if watch.observe(healthy) && process.start_kill().is_err() {
                watch.misses = 2;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn insert(rt: &mut WarpState) {
        rt.tunnels.insert(
            40000,
            WarpTunnel {
                port: 40000,
                index: 0,
                endpoint: String::new(),
                split: false,
                egress: None,
                started_at: 1,
                child: None,
            },
        );
    }

    #[test]
    fn stopped_setup_cannot_publish_or_clear_a_replacement() {
        let mut rt = WarpState::default();
        let (old, mut cancel) = Setup::claim(&mut rt, false).unwrap();
        let old = std::mem::ManuallyDrop::new(old);
        assert!(Setup::claim(&mut rt, true).is_none());
        rt.stop();
        assert_eq!(cancel.try_recv(), Ok(()));
        let next = std::mem::ManuallyDrop::new(Setup::claim(&mut rt, false).unwrap().0);
        old.finish(&mut rt);
        assert!(!old.owns(&rt));
        assert!(next.owns(&rt));
        next.finish(&mut rt);
        assert!(!rt.busy);
    }

    #[test]
    fn three_consecutive_misses_request_one_stop_and_only_exit_removes_the_tunnel() {
        let mut rt = WarpState::default();
        insert(&mut rt);
        let mut watch = Watch::default();
        for ok in [false, false, true, false, false] {
            assert!(!watch.observe(ok));
        }
        assert!(watch.observe(false));
        assert_eq!(watch.misses, 3);
        assert!(!watch.observe(false));
        assert!(rt.tunnels.contains_key(&40000));
        assert!(rt.remove_exited(0, 40000));
        assert!(!rt.remove_exited(0, 40000));
        assert_eq!(rt.state, "error");
    }

    #[test]
    fn deliberate_stop_and_late_exit_do_not_remove_reused_ports() {
        let mut rt = WarpState::default();
        insert(&mut rt);
        rt.stop();
        assert!(!rt.remove_exited(0, 40000));
        insert(&mut rt);
        assert!(!rt.remove_exited(0, 40000));
        assert!(rt.tunnels.contains_key(&40000));
        assert!(rt.remove_exited(rt.epoch, 40000));
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PendingHelper<'a>(&'a AtomicUsize);
    impl Drop for PendingHelper<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn warp_stop_cancels_registration_rotation_and_unadmitted_readiness() {
        for (fresh, ready) in [(false, false), (true, false), (false, true)] {
            let mut rt = WarpState::default();
            let (setup, mut cancel) = Setup::claim(&mut rt, fresh).unwrap();
            let setup = std::mem::ManuallyDrop::new(setup);
            let dropped = AtomicUsize::new(0);
            let (tx, rx) = oneshot::channel();
            let started = AtomicUsize::new(0);
            let work = async {
                let _helper = ready.then_some(()).map(|_| PendingHelper(&dropped));
                started.fetch_add(1, Ordering::SeqCst);
                rx.await.unwrap()
            };
            {
                let stage = stage(&mut cancel, work);
                tokio::pin!(stage);
                tokio::select! {biased; _=&mut stage=>panic!("completed before stop"), _=std::future::ready(())=>{} }
                assert_eq!(started.load(Ordering::SeqCst), 1);
                rt.stop();
                tx.send(7u32).unwrap();
                assert_eq!(stage.await, None);
            }
            assert_eq!(dropped.load(Ordering::SeqCst), usize::from(ready));
            assert!(!setup.owns(&rt));
            assert!(!rt.busy && rt.tunnels.is_empty());
            assert_eq!(rt.state, "disconnected");
        }
    }
}
