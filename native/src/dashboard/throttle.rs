//! Separate bounded failure windows for dashboard login and client authentication.
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::{LazyLock, Mutex},
};

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Action {
    Wait,
    Fail,
    Clear,
    Reset,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Login,
    Key,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    scope: Scope,
    op: Action,
    ip: String,
    now: u64,
}

struct Bucket {
    order: u64,
    times: Vec<u64>,
}

struct Gate {
    max: usize,
    window: u64,
    capacity: usize,
    hits: HashMap<String, Bucket>,
    order: BTreeMap<u64, String>,
    sequence: u64,
}

fn address(ip: &str) -> String {
    let raw = ip.split('%').next().unwrap_or(ip);
    match raw.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            let [a, b, c, d, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
        Err(_) => ip.to_owned(),
    }
}

impl Gate {
    fn new(max: usize, window: u64, capacity: usize) -> Self {
        Self {
            max,
            window,
            capacity,
            hits: HashMap::new(),
            order: BTreeMap::new(),
            sequence: 0,
        }
    }

    fn apply(&mut self, op: Action, ip: &str, now: u64) -> i32 {
        if matches!(op, Action::Reset) {
            self.hits.clear();
            self.order.clear();
            return 0;
        }
        let key = address(ip);
        if let Some(old) = self.hits.get_mut(&key) {
            old.times.retain(|&t| t.saturating_add(self.window) > now);
            if matches!(op, Action::Wait) && !old.times.is_empty() {
                if old.times.len() < self.max {
                    return 0;
                }
                let wait = old.times[0].saturating_add(self.window).saturating_sub(now);
                return wait.div_ceil(1000).min(i32::MAX as u64) as i32;
            }
        }
        let mut times = self
            .hits
            .remove(&key)
            .map(|bucket| {
                self.order.remove(&bucket.order);
                bucket.times
            })
            .unwrap_or_default();
        if matches!(op, Action::Fail) {
            times.push(now);
            self.sequence += 1;
            self.order.insert(self.sequence, key.clone());
            self.hits.insert(
                key,
                Bucket {
                    order: self.sequence,
                    times,
                },
            );
            if self.hits.len() > self.capacity
                && let Some((_, old)) = self.order.pop_first()
            {
                self.hits.remove(&old);
            }
        }
        0
    }
}

static LOGIN: LazyLock<Mutex<Gate>> = LazyLock::new(|| Mutex::new(Gate::new(5, 600_000, 5000)));
static KEY: LazyLock<Mutex<Gate>> = LazyLock::new(|| Mutex::new(Gate::new(30, 300_000, 5000)));

/// # Safety
/// Caller provides a live immutable slice for this call. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dashboard_gate_v1(ptr: *const u8, len: u64) -> i32 {
    if ptr.is_null() || !(1..=4096).contains(&len) {
        return -1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: bounded by the length check and the caller's lifetime contract.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        let Ok(req) = serde_json::from_slice::<Request>(bytes) else {
            return -1;
        };
        let gate = match req.scope {
            Scope::Login => &LOGIN,
            Scope::Key => &KEY,
        };
        let Ok(mut state) = gate.lock() else {
            return -1;
        };
        state.apply(req.op, &req.ip, req.now)
    })
    .unwrap_or(-1)
}

#[cfg(test)]
#[path = "throttle_tests.rs"]
mod tests;
