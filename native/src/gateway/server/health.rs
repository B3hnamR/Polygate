use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum State {
    Available,
    Unchecked,
    Unavailable,
    Cooldown,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Health {
    state: State,
    fail_count: u64,
    cooldown_until: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Observation {
    status: u16,
    quota: bool,
    cooldowns: bool,
    first_pause: u64,
    retry_after: f64,
    now: u64,
}

impl Health {
    pub fn next(mut self, event: Observation) -> Self {
        let limited = event.status == 429 || event.quota;
        let transient = event.status == 403 || event.status >= 500;
        if event.status < 400 {
            self.state = State::Available;
            self.fail_count = 0;
            self.cooldown_until = 0.0;
        } else if !event.cooldowns && (limited || transient) {
            self.state = State::Unchecked;
            self.cooldown_until = 0.0;
        } else if limited || transient {
            let delay = if limited {
                event.retry_after.max(match self.fail_count {
                    0 => event.first_pause as f64,
                    1 | 2 => 3_600_000.0,
                    _ => 21_600_000.0,
                })
            } else {
                60_000.0
            };
            self.state = State::Cooldown;
            self.fail_count = self.fail_count.saturating_add(1);
            self.cooldown_until = event.now as f64 + delay;
        } else if matches!(event.status, 404 | 410) {
            self.state = State::Unavailable;
        }
        self
    }
}

#[derive(Deserialize)]
pub(super) struct Check {
    pub id: u64,
    current: Health,
    event: Observation,
}

pub(super) fn reply(frame: &str) -> std::io::Result<String> {
    let check: Check = serde_json::from_str(frame)
        .map_err(|_| std::io::Error::other("Invalid model health frame"))?;
    let result = check.current.next(check.event);
    let json = serde_json::to_string(&result).map_err(std::io::Error::other)?;
    Ok(format!("H{} {}\n", check.id, json))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_limits_escalate_then_success_clears_the_pause() {
        let mut current = serde_json::json!({"state":"available","failCount":0,"cooldownUntil":0});
        for (status, failures, until) in [(429,1,900100.),(429,2,3600100.),(429,3,3600100.),(200,0,0.)] {
            let frame = serde_json::json!({
                "id": 7, "current": current,
                "event":{"status":status,"quota":false,"cooldowns":true,
                    "retryAfter":0,"firstPause":900000,"now":100}
            });
            let line = reply(&frame.to_string()).unwrap();
            current = serde_json::from_str(line.strip_prefix("H7 ").unwrap()).unwrap();
            assert_eq!(current["failCount"], failures);
            assert_eq!(current["cooldownUntil"], until);
        }
    }

    #[test]
    fn fractional_retry_after_survives_pipe() {
        let request = serde_json::json!({
            "id": 8,
            "current":{"state":"available","failCount":0,"cooldownUntil":0},
            "event":{"status":429,"quota":false,"cooldowns":true,
                "retryAfter":999999.5,"firstPause":900000,"now":100}
        });
        let line = reply(&request.to_string()).unwrap();
        let data: Health = serde_json::from_str(line.strip_prefix("H8 ").unwrap()).unwrap();
        assert_eq!(data.cooldown_until, 1000099.5);
        assert_eq!(data.fail_count, 1);
    }
}
