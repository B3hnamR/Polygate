//! WorkBuddy generation failure, account health, token TTL, and schedule policies.
//! Receives only anonymous numeric and boolean state; no credentials or identities.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    HttpFailure {
        status: u16,
        #[serde(rename = "hasRefresh")]
        has_refresh: bool,
        #[serde(rename = "retriedAuth")]
        retried_auth: bool,
        #[serde(rename = "hasNext")]
        has_next: bool,
        aborted: bool,
    },
    Health {
        accounts: Vec<HealthAccount>,
        cn: bool,
        global: bool,
    },
    TokenExpires {
        #[serde(rename = "expiresIn")]
        expires_in: Option<f64>,
        now: i64,
    },
    SaveSchedule {
        strategy: String,
        previous: String,
        current: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthAccount {
    paused: bool,
    disabled: bool,
    credits: Option<f64>,
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::HttpFailure {
            status,
            has_refresh,
            retried_auth,
            has_next,
            aborted,
        } => {
            let clear_expiry = status == 401;
            let refresh_auth = status == 401 && !retried_auth && has_refresh;
            let disable_account = status == 401 && !refresh_auth;
            let retryable = matches!(status, 401 | 402 | 429) || status >= 500;
            json!({
                "clearExpiry": clear_expiry,
                "refreshAuth": refresh_auth,
                "disableAccount": disable_account,
                "rotate": !refresh_auth && has_next && !aborted && retryable,
            })
        }
        Request::Health {
            accounts,
            cn,
            global,
        } => {
            let mut healthy = 0usize;
            let mut low_credit = 0usize;
            let mut zero_credit = 0usize;
            let mut reauth = 0usize;
            for a in &accounts {
                if a.disabled {
                    reauth += 1;
                }
                if !a.paused && !a.disabled {
                    healthy += 1;
                    if let Some(c) = a.credits.filter(|v| v.is_finite()) {
                        if c > 0.0 && c < 10.0 {
                            low_credit += 1;
                        } else if c == 0.0 {
                            zero_credit += 1;
                        }
                    }
                }
            }
            json!({
                "healthy": healthy,
                "total": accounts.len(),
                "lowCredit": low_credit,
                "zeroCredit": zero_credit,
                "reauth": reauth,
                "cn": cn,
                "global": global,
            })
        }
        Request::TokenExpires { expires_in, now } => {
            let ttl_sec = expires_in
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(3600.0);
            let ttl_ms = (ttl_sec * 1000.0).min(i64::MAX as f64 / 2.0) as i64;
            json!({ "expires": now.saturating_add(ttl_ms) })
        }
        Request::SaveSchedule {
            strategy,
            previous,
            current,
        } => {
            if !matches!(strategy.as_str(), "weighted" | "round_robin" | "sequential") {
                json!({ "ok": false, "status": 400, "strategy": Value::Null })
            } else if previous != current {
                json!({ "ok": false, "status": 409, "strategy": Value::Null })
            } else {
                json!({ "ok": true, "status": 200, "strategy": strategy })
            }
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_workbuddy_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn handles_401_refresh_disable_and_rotation() {
        let refresh = eval(
            json!({"op":"http_failure","status":401,"hasRefresh":true,"retriedAuth":false,"hasNext":true,"aborted":false}),
        );
        assert_eq!(refresh["refreshAuth"], true);
        assert_eq!(refresh["disableAccount"], false);
        assert_eq!(refresh["rotate"], false);

        let disable = eval(
            json!({"op":"http_failure","status":401,"hasRefresh":true,"retriedAuth":true,"hasNext":true,"aborted":false}),
        );
        assert_eq!(disable["refreshAuth"], false);
        assert_eq!(disable["disableAccount"], true);
        assert_eq!(disable["rotate"], true);
    }

    #[test]
    fn validates_schedule_and_health_counts() {
        assert_eq!(
            eval(json!({"op":"save_schedule","strategy":"weighted","previous":"a","current":"b"}))
                ["status"],
            409
        );
        assert_eq!(
            eval(json!({"op":"token_expires","expiresIn":-5,"now":1000}))["expires"],
            3_601_000
        );
        let h = eval(
            json!({"op":"health","accounts":[{"paused":false,"disabled":false,"credits":5.0},{"paused":false,"disabled":false,"credits":0.0},{"paused":false,"disabled":true,"credits":0.0}],"cn":true,"global":false}),
        );
        assert_eq!(h["healthy"], 2);
        assert_eq!(h["lowCredit"], 1);
        assert_eq!(h["zeroCredit"], 1);
        assert_eq!(h["reauth"], 1);
    }
}
