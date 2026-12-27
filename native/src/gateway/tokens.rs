//! The worker sends persisted usage with every request. This ledger owns only
//! outstanding holds and the rolling window, serialized on the admission pipe.
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};

const MINUTE: u64 = 60_000;
pub(super) const MAX_TOKENS: u64 = (1 << 53) - 1;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub(super) enum Frame {
    Check {
        id: u64,
        key: String,
        now: u64,
        tpm: u64,
    },
    Reserve {
        id: u64,
        key: String,
        now: u64,
        permission: super::grants::Permission,
        amount: u64,
        bound: Option<super::bounds::Bound>,
        used: u64,
        budget: u64,
        tpm: u64,
    },
    Settle {
        id: u64,
        now: u64,
        tokens: Option<u64>,
        evidence: Option<super::metering::Evidence>,
    },
}

#[derive(Default)]
struct Account {
    held: u128,
    recent: u128,
    charges: VecDeque<(u64, u64)>,
}

impl Account {
    fn prune(&mut self, now: u64) {
        while let Some(&(time, tokens)) = self.charges.front() {
            if time.saturating_add(MINUTE) > now {
                break;
            }
            self.recent -= u128::from(tokens);
            self.charges.pop_front();
        }
    }

    fn check(&self, now: u64, tpm: u64, amount: u64) -> String {
        let spent = self.recent + self.held;
        if tpm == 0 || spent < u128::from(tpm) && spent + u128::from(amount) <= u128::from(tpm) {
            return "ok".into();
        }
        let seconds = self.charges.front().map_or(1, |(time, _)| {
            time.saturating_add(MINUTE)
                .saturating_sub(now)
                .div_ceil(1000)
                .max(1)
        });
        let reason = if spent >= u128::from(tpm) {
            "rate"
        } else {
            "allowance"
        };
        format!("{reason}:{seconds}")
    }
}

#[derive(Default)]
pub(super) struct Ledger {
    accounts: HashMap<String, Account>,
    holds: HashMap<u64, (String, u64)>,
    last_time: u64,
    last_cleanup: u64,
}

impl Ledger {
    pub(super) fn has_holds(&self) -> bool {
        !self.holds.is_empty()
    }

    pub(super) fn apply(&mut self, frame: Frame) -> Option<(u64, String)> {
        use Frame::*;
        // Keep charge timestamps ordered when the wall clock moves backwards.
        let now = match &frame {
            Check { now, .. } | Reserve { now, .. } | Settle { now, .. } => *now,
        }
        .max(self.last_time);
        self.last_time = now;
        if now.saturating_sub(self.last_cleanup) >= MINUTE {
            self.accounts.retain(|_, a| {
                a.prune(now);
                a.held != 0 || a.recent != 0
            });
            self.last_cleanup = now;
        }
        match frame {
            Check { id, key, tpm, .. } => {
                let a = self.accounts.entry(key).or_default();
                a.prune(now);
                Some((id, a.check(now, tpm, 0)))
            }
            Reserve {
                id,
                key,
                amount,
                bound,
                permission,
                used,
                budget,
                tpm,
                ..
            } => {
                if !permission.allowed() {
                    return Some((id, "forbidden".into()));
                }
                if (budget > 0 || tpm > 0)
                    && bound.as_ref().and_then(super::bounds::Bound::amount) != Some(amount)
                {
                    return Some((id, "invalid".into()));
                }
                if amount > MAX_TOKENS || self.holds.contains_key(&id) {
                    return Some((id, "invalid".into()));
                }
                let a = self.accounts.entry(key.clone()).or_default();
                a.prune(now);
                if budget > 0 && u128::from(used) + a.held + u128::from(amount) > u128::from(budget)
                {
                    return Some((id, "budget".into()));
                }
                let decision = a.check(now, tpm, amount);
                if decision == "ok" {
                    a.held += u128::from(amount);
                    self.holds.insert(id, (key, amount));
                }
                Some((id, decision))
            }
            Settle {
                id,
                tokens,
                evidence,
                ..
            } => {
                let (key, amount) = self.holds.remove(&id)?;
                let a = self.accounts.entry(key).or_default();
                a.held -= u128::from(amount);
                let debit = match evidence {
                    Some(sample) => sample.charge(),
                    None => tokens.filter(|n| *n <= MAX_TOKENS).unwrap_or(amount),
                };
                if debit > 0 {
                    a.recent += u128::from(debit);
                    a.charges.push_back((now, debit));
                }
                None
            }
        }
    }
}

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;
