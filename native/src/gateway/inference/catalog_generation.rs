//! A response may publish only while it owns the latest refresh for this provider.
//! The mutex is held for local publication only, never across network I/O.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

#[derive(Default)]
pub(super) struct Refreshes(Mutex<HashMap<String, Weak<()>>>);

pub(super) struct Pending<'a> {
    registry: &'a Refreshes,
    provider: &'a str,
    token: Arc<()>,
}
impl Refreshes {
    pub(super) fn begin<'a>(&'a self, provider: &'a str) -> Pending<'a> {
        let token = Arc::new(());
        let mut current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        current.insert(provider.into(), Arc::downgrade(&token));
        Pending {
            registry: self,
            provider,
            token,
        }
    }

    pub(super) fn invalidate(&self, provider: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider);
    }
}

impl Pending<'_> {
    pub(super) fn current(&self) -> bool {
        self.registry
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(self.provider)
            .is_some_and(|id| id.ptr_eq(&Arc::downgrade(&self.token)))
    }

    pub(super) fn publish(
        &self,
        apply: impl FnOnce() -> Result<usize, String>,
    ) -> Result<usize, String> {
        let current = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        if !current
            .get(self.provider)
            .is_some_and(|id| id.ptr_eq(&Arc::downgrade(&self.token)))
        {
            return Ok(0);
        }
        apply()
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let mut current = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        if current
            .get(self.provider)
            .is_some_and(|id| id.ptr_eq(&Arc::downgrade(&self.token)))
        {
            current.remove(self.provider);
        }
    }
}
