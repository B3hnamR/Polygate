//! Candidate for native ownership. Compare against synchronous worker updates
//! before introducing any asynchronous boundary around model writes.
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum State {
    Available,
    Unchecked,
    Unavailable,
    Cooldown,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Health {
    state: State,
    fail_count: u64,
    cooldown_until: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Observation {
    status: u16,
    quota: bool,
    cooldowns: bool,
    first_pause: u64,
    retry_after: u64,
    now: u64,
}

impl Health {
    pub fn next(mut self, event: Observation) -> Self {
        let limited = event.status == 429 || event.quota;
        let transient = event.status == 403 || event.status >= 500;
        if event.status < 400 {
            self.state = State::Available;
            self.fail_count = 0;
            self.cooldown_until = 0;
        } else if !event.cooldowns && (limited || transient) {
            self.state = State::Unchecked;
            self.cooldown_until = 0;
        } else if limited || transient {
            let delay = if limited {
                event.retry_after.max(match self.fail_count {
                    0 => event.first_pause,
                    1 | 2 => 3_600_000,
                    _ => 21_600_000,
                })
            } else {
                60_000
            };
            self.state = State::Cooldown;
            self.fail_count = self.fail_count.saturating_add(1);
            self.cooldown_until = event.now.saturating_add(delay);
        } else if matches!(event.status, 404 | 410) {
            self.state = State::Unavailable;
        }
        self
    }
}
