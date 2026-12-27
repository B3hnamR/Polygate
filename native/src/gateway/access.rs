//! Client API keys only. The worker keeps the vault and per-IP failure gate.
use super::tokens::{Frame, Ledger};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
pub(super) struct Request {
    #[cfg(test)]
    pub id: u64,
    pub now: u64,
    pub count: bool,
    pub presented: String,
    pub keys: Vec<Key>,
}

#[derive(Deserialize)]
pub(super) struct Key {
    pub id: String,
    pub tag: String,
    pub enabled: bool,
    pub expires: u64,
    pub budget: u64,
    pub used: u64,
    pub rpm: u64,
    pub tpm: u64,
}

#[derive(Default)]
pub(super) struct Access {
    recent: HashMap<String, VecDeque<u64>>,
    cleanup: u64,
}

impl Access {
    pub fn decide(&mut self, req: Request, ledger: &mut Ledger) -> String {
        // Compare fixed-width HMACs and scan the complete list even on a hit.
        let mut matched = None;
        for (index, key) in req.keys.iter().enumerate() {
            let same = key.tag.as_bytes().ct_eq(req.presented.as_bytes());
            if bool::from(same) && key.tag.len() == 64 && matched.is_none() {
                matched = Some((index, key));
            }
        }
        let Some((index, key)) = matched else {
            return "invalid".into();
        };
        let now = req.now;
        let result = if !key.enabled {
            "disabled".into()
        } else if key.expires != 0 && key.expires < now {
            "expired".into()
        } else if key.budget != 0 && key.used >= key.budget {
            "budget".into()
        } else if req.count {
            self.admit(key, now, ledger)
        } else {
            "ok".into()
        };
        format!("{index}:{result}")
    }

    fn admit(&mut self, key: &Key, now: u64, ledger: &mut Ledger) -> String {
        let recent = |t: &u64| t.saturating_add(60_000) > now;
        if now.saturating_sub(self.cleanup) >= 60_000 {
            self.recent.retain(|_, times| {
                times.retain(recent);
                !times.is_empty()
            });
            self.cleanup = now;
        }
        let times = self.recent.entry(key.id.clone()).or_default();
        while times.front().is_some_and(|t| !recent(t)) {
            times.pop_front();
        }
        if key.rpm > 0 && times.len() as u64 >= key.rpm {
            let wait = times[0].saturating_add(60_000).saturating_sub(now);
            return format!("rpm:{}", wait.div_ceil(1000).max(1));
        }
        if key.tpm > 0 {
            let check = Frame::Check {
                id: 0,
                key: key.id.clone(),
                now,
                tpm: key.tpm,
            };
            let Some((_, status)) = ledger.apply(check) else {
                return "error".into();
            };
            if status != "ok" {
                return status;
            }
        }
        times.push_back(now);
        "ok".into()
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
