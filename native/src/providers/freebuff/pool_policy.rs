//! Freebuff circuit breaker, account selection, and pool availability policy.
//! Receives only anonymous numeric and boolean state; no credentials, IDs, or reasons.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const FAILURE_THRESHOLD: u32 = 4;
pub(super) const HALF_OPEN_SUCCESS_TO_CLOSE: u32 = 2;
pub(super) const BASE_COOLDOWN_MS: i64 = 60_000;
pub(super) const MAX_COOLDOWN_MS: i64 = 600_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct BreakerState {
    state: CircuitState,
    consecutive_failures: u32,
    half_open_successes: u32,
    open_until: Option<i64>,
    probing: bool,
    trips: u32,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    CanAllow {
        breaker: BreakerState,
        now: i64,
    },
    Allow {
        breaker: BreakerState,
        now: i64,
    },
    Success {
        breaker: BreakerState,
    },
    Failure {
        breaker: BreakerState,
        now: i64,
    },
    Trip {
        breaker: BreakerState,
        now: i64,
    },
    Cooldown {
        breaker: BreakerState,
        seconds: f64,
        now: i64,
    },
    Reset {
        breaker: BreakerState,
    },
    Snapshot {
        breaker: BreakerState,
        now: i64,
    },
    Pick {
        candidates: Vec<Candidate>,
    },
    Availability {
        accounts: Vec<AccountSummary>,
        #[serde(rename = "workspaceEnabled")]
        workspace_enabled: bool,
        #[serde(rename = "deviceWorkerRunning")]
        device_worker_running: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Candidate {
    eligible: bool,
    allowed: bool,
    score: f64,
    last_used: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AccountSummary {
    kind: String,
    enabled: bool,
    allowed: bool,
    freebucks_balance: Option<f64>,
    daily_remaining: Option<f64>,
    has_streak: bool,
}

fn can_allow(b: &BreakerState, now: i64) -> bool {
    match b.state {
        CircuitState::Closed => true,
        CircuitState::HalfOpen => !b.probing,
        CircuitState::Open => b.open_until.is_some_and(|until| now >= until),
    }
}

fn trip(b: &mut BreakerState, now: i64) {
    b.trips = b.trips.saturating_add(1);
    b.state = CircuitState::Open;
    b.consecutive_failures = FAILURE_THRESHOLD;
    b.half_open_successes = 0;
    b.probing = false;
    let shift = b.trips.clamp(1, 5) - 1;
    let cd = BASE_COOLDOWN_MS
        .saturating_mul(1_i64 << shift)
        .min(MAX_COOLDOWN_MS);
    b.open_until = Some(now.saturating_add(cd));
}

fn js_round2(value: f64) -> f64 {
    (value * 100.0 + 0.5).floor() / 100.0
}

pub(super) fn run(req: Request) -> Value {
    match req {
        Request::CanAllow { breaker, now } => json!({ "allowed": can_allow(&breaker, now) }),
        Request::Allow { mut breaker, now } => {
            let allowed = match breaker.state {
                CircuitState::Closed => true,
                CircuitState::HalfOpen if !breaker.probing => {
                    breaker.probing = true;
                    true
                }
                CircuitState::Open if breaker.open_until.is_some_and(|until| now >= until) => {
                    breaker.state = CircuitState::HalfOpen;
                    breaker.half_open_successes = 0;
                    breaker.probing = true;
                    true
                }
                _ => false,
            };
            json!({ "allowed": allowed, "breaker": breaker })
        }
        Request::Success { mut breaker } => {
            breaker.consecutive_failures = 0;
            breaker.probing = false;
            if breaker.state == CircuitState::HalfOpen {
                breaker.half_open_successes = breaker.half_open_successes.saturating_add(1);
                if breaker.half_open_successes >= HALF_OPEN_SUCCESS_TO_CLOSE {
                    breaker.state = CircuitState::Closed;
                    breaker.open_until = None;
                    breaker.half_open_successes = 0;
                }
            }
            json!({ "breaker": breaker })
        }
        Request::Failure { mut breaker, now } => {
            breaker.consecutive_failures = breaker.consecutive_failures.saturating_add(1);
            breaker.probing = false;
            if breaker.state == CircuitState::HalfOpen
                || (breaker.state == CircuitState::Closed
                    && breaker.consecutive_failures >= FAILURE_THRESHOLD)
            {
                trip(&mut breaker, now);
            }
            json!({ "breaker": breaker })
        }
        Request::Trip { mut breaker, now } => {
            trip(&mut breaker, now);
            json!({ "breaker": breaker })
        }
        Request::Cooldown {
            mut breaker,
            seconds,
            now,
        } => {
            breaker.trips = breaker.trips.saturating_add(1);
            breaker.state = CircuitState::Open;
            breaker.consecutive_failures = FAILURE_THRESHOLD;
            breaker.half_open_successes = 0;
            breaker.probing = false;
            let raw_ms = if seconds.is_finite() {
                seconds * 1000.0
            } else {
                0.0
            };
            let ms = raw_ms.clamp(1000.0, MAX_COOLDOWN_MS as f64) as i64;
            breaker.open_until = Some(now.saturating_add(ms));
            json!({ "breaker": breaker })
        }
        Request::Reset { mut breaker } => {
            breaker.state = CircuitState::Closed;
            breaker.consecutive_failures = 0;
            breaker.half_open_successes = 0;
            breaker.open_until = None;
            breaker.probing = false;
            json!({ "breaker": breaker })
        }
        Request::Snapshot { breaker, now } => {
            let cooldown_seconds = breaker
                .open_until
                .filter(|&until| until > now)
                .map(|until| ((until - now) as f64 / 1000.0).ceil() as i64);
            let effective = if breaker.state == CircuitState::Open
                && breaker.open_until.is_some_and(|until| now >= until)
            {
                CircuitState::HalfOpen
            } else {
                breaker.state
            };
            json!({
                "state": effective,
                "cooldownSeconds": cooldown_seconds,
            })
        }
        Request::Pick { candidates } => {
            let mut chosen: Option<usize> = None;
            let mut best_score = f64::NEG_INFINITY;
            let mut best_used = f64::INFINITY;
            for (idx, c) in candidates.iter().enumerate() {
                if !c.eligible || !c.allowed {
                    continue;
                }
                if c.score > best_score || (c.score == best_score && c.last_used < best_used) {
                    chosen = Some(idx);
                    best_score = c.score;
                    best_used = c.last_used;
                }
            }
            json!({ "index": chosen })
        }
        Request::Availability {
            accounts,
            workspace_enabled,
            device_worker_running,
        } => {
            let mut enabled = 0usize;
            let mut ready = 0usize;
            let mut cooling = 0usize;
            let mut cookie_count = 0usize;
            let mut bearer_count = 0usize;
            let mut total_freebucks = 0.0_f64;
            let mut total_daily = 0.0_f64;
            let mut active_streaks = 0usize;
            for a in &accounts {
                if a.kind == "cookie" {
                    cookie_count += 1;
                } else {
                    bearer_count += 1;
                }
                if let Some(v) = a.freebucks_balance.filter(|v| v.is_finite()) {
                    total_freebucks += v;
                }
                if let Some(v) = a.daily_remaining.filter(|v| v.is_finite()) {
                    total_daily += v;
                }
                if a.has_streak {
                    active_streaks += 1;
                }
                if !a.enabled {
                    continue;
                }
                enabled += 1;
                if a.allowed {
                    ready += 1;
                } else {
                    cooling += 1;
                }
            }
            json!({
                "total": accounts.len(),
                "enabled": enabled,
                "ready": ready,
                "cooling": cooling,
                "cookieCount": cookie_count,
                "bearerCount": bearer_count,
                "totalFreebucks": js_round2(total_freebucks),
                "totalDailyRemaining": js_round2(total_daily),
                "activeStreaks": active_streaks,
                "workspaceEnabled": workspace_enabled,
                "deviceWorkerRunning": device_worker_running,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed() -> BreakerState {
        BreakerState {
            state: CircuitState::Closed,
            consecutive_failures: 0,
            half_open_successes: 0,
            open_until: None,
            probing: false,
            trips: 0,
        }
    }

    #[test]
    fn breaker_opens_backs_off_and_closes() {
        let mut b = closed();
        for i in 0..4 {
            let out = run(Request::Failure {
                breaker: b,
                now: 1000 + i,
            });
            b = serde_json::from_value(out["breaker"].clone()).unwrap();
        }
        assert_eq!(b.state, CircuitState::Open);
        assert_eq!(b.open_until, Some(61_003));
        let out = run(Request::Allow {
            breaker: b.clone(),
            now: 61_003,
        });
        assert_eq!(out["allowed"], true);
        let b2: BreakerState = serde_json::from_value(out["breaker"].clone()).unwrap();
        assert_eq!(b2.state, CircuitState::HalfOpen);
        assert!(b2.probing);
        let b3: BreakerState =
            serde_json::from_value(run(Request::Success { breaker: b2 })["breaker"].clone())
                .unwrap();
        assert_eq!(b3.state, CircuitState::HalfOpen);
        let b4: BreakerState =
            serde_json::from_value(run(Request::Success { breaker: b3 })["breaker"].clone())
                .unwrap();
        assert_eq!(b4.state, CircuitState::Closed);
        assert_eq!(b4.open_until, None);
    }

    #[test]
    fn pick_prefers_score_then_lru_and_ignores_ineligible() {
        let out = run(Request::Pick {
            candidates: vec![
                Candidate {
                    eligible: false,
                    allowed: true,
                    score: 0.0,
                    last_used: 0.0,
                },
                Candidate {
                    eligible: true,
                    allowed: true,
                    score: -5.0,
                    last_used: 1.0,
                },
                Candidate {
                    eligible: true,
                    allowed: true,
                    score: 0.0,
                    last_used: 20.0,
                },
                Candidate {
                    eligible: true,
                    allowed: true,
                    score: 0.0,
                    last_used: 10.0,
                },
            ],
        });
        assert_eq!(out["index"], 3);
    }
}
