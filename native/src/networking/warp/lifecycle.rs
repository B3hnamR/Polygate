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

#[path = "recovery.rs"]
mod recovery;

#[derive(Default)]
struct Health {
    socket: Watch,
    trace: Watch,
    stopping: bool,
}
impl Health {
    fn request_stop(&mut self, socket: bool, trace: Option<bool>, stop: impl FnOnce() -> bool) {
        if self.stopping {
            return;
        }
        let local = self.socket.observe(socket);
        // A successful SOCKS negotiation or normal chat cannot clear a failed trace.
        let remote = trace.is_some_and(|ok| self.trace.observe(ok));
        if local || remote {
            self.stopping = stop();
            if !self.stopping {
                if local {
                    self.socket.misses = 2;
                }
                if remote {
                    self.trace.misses = 2;
                }
            }
        }
    }
}

pub(super) fn monitor(root: PathBuf, epoch: u64, port: u16, retries: u8) {
    tokio::spawn(async move {
        let mut health = Health::default();
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            if !runtime()
                .lock()
                .is_ok_and(|rt| rt.epoch == epoch && rt.tunnels.contains_key(&port))
            {
                return;
            }
            let socket = socks5_alive(port, 1500).await;
            let info = if socket && !health.stopping {
                trace_via_socks(port, 4000)
                    .await
                    .filter(|e| e.warp != "off" && e.ip.parse::<std::net::IpAddr>().is_ok())
            } else {
                None
            };
            let Ok(mut rt) = runtime().lock() else { return };
            if rt.epoch != epoch {
                return;
            }
            let Some(tunnel) = rt.tunnels.get_mut(&port) else {
                return;
            };
            let Some(process) = tunnel.child.as_mut() else {
                return;
            };
            if matches!(process.try_wait(), Ok(Some(_))) {
                let index = tunnel.index;
                let stable = now_ms().saturating_sub(tunnel.started_at) >= 60_000;
                if rt.remove_exited(epoch, port) {
                    recovery::schedule(root, epoch, index, if stable { 0 } else { retries });
                }
                return;
            }
            health.request_stop(socket, socket.then_some(info.is_some()), || {
                process.start_kill().is_ok()
            });
            if let Some(egress) = info {
                tunnel.egress = Some(egress.clone());
                rt.egress = Some(egress);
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

#[cfg(test)]
mod health_tests {
    use super::*;
    #[test]
    fn warp_live_socket_cannot_hide_three_failed_traces() {
        let mut health = Health::default();
        let mut calls = 0;
        for i in 1..=4 {
            health.request_stop(true, Some(false), || {
                calls += 1;
                true
            });
            assert_eq!(calls, usize::from(i >= 3));
        }
        assert_eq!(health.trace.misses, 3);
        assert_eq!(health.socket.misses, 0);
    }
    #[test]
    fn warp_only_a_good_trace_resets_remote_failures() {
        let mut health = Health::default();
        for (socket, trace, expected) in [
            (true, Some(false), 1),
            (false, None, 1),
            (true, Some(true), 0),
            (true, Some(false), 1),
        ] {
            health.request_stop(socket, trace, || panic!("premature stop"));
            assert_eq!(health.trace.misses, expected);
        }
        let mut local = Health::default();
        let mut kills = 0;
        for _ in 0..4 {
            local.request_stop(false, None, || {
                kills += 1;
                true
            });
        }
        assert_eq!(kills, 1);
    }
}
