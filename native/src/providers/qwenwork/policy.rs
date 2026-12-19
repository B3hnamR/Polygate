//! QwenWork option validation, generation failure/cooldown, and account health policies.
//! Receives only numeric, boolean, and enum state; no credentials or account identities.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QOptions {
    pace_ms: i64,
    rate_seconds: i64,
    balance_minutes: i64,
    refresh_minutes: i64,
    login_minutes: i64,
    effort: String,
    fallback: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
enum Request {
    ValidateOptions {
        #[serde(rename = "paceMs")]
        pace_ms: Value,
        #[serde(rename = "rateSeconds")]
        rate_seconds: Value,
        #[serde(rename = "balanceMinutes")]
        balance_minutes: Value,
        #[serde(rename = "refreshMinutes")]
        refresh_minutes: Value,
        #[serde(rename = "loginMinutes")]
        login_minutes: Value,
        effort: Value,
        fallback: Value,
    },
    HttpFailure {
        status: u16,
        #[serde(rename = "emptyBalance")]
        empty_balance: bool,
        #[serde(rename = "hasRetried")]
        has_retried: bool,
        #[serde(rename = "hasNext")]
        has_next: bool,
        #[serde(rename = "retryAfterSeconds")]
        retry_after_seconds: f64,
        failures: u32,
        #[serde(rename = "rateSeconds")]
        rate_seconds: i64,
        #[serde(rename = "balanceMinutes")]
        balance_minutes: i64,
        now: i64,
    },
    Health {
        accounts: Vec<HealthAccount>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthAccount {
    usable: bool,
    disabled: bool,
    credits: Option<f64>,
}

fn bounded_int(v: &Value, min: i64, max: i64) -> Option<i64> {
    if let Some(i) = v.as_i64() {
        return (min..=max).contains(&i).then_some(i);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f >= min as f64 && f <= max as f64 {
        Some(f as i64)
    } else {
        None
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ValidateOptions {
            pace_ms,
            rate_seconds,
            balance_minutes,
            refresh_minutes,
            login_minutes,
            effort,
            fallback,
        } => {
            let checks = [
                ("paceMs", &pace_ms, 100, 10_000),
                ("rateSeconds", &rate_seconds, 5, 3600),
                ("balanceMinutes", &balance_minutes, 1, 60),
                ("refreshMinutes", &refresh_minutes, 0, 1440),
                ("loginMinutes", &login_minutes, 1, 30),
            ];
            let mut vals = [0_i64; 5];
            for (idx, (key, val, min, max)) in checks.iter().enumerate() {
                let Some(parsed) = bounded_int(val, *min, *max) else {
                    return serde_json::to_vec(
                        &json!({ "ok": false, "invalidKey": key, "options": Value::Null }),
                    )
                    .ok();
                };
                vals[idx] = parsed;
            }
            let Some(eff) = effort
                .as_str()
                .filter(|s| matches!(*s, "auto" | "low" | "medium" | "high" | "none"))
            else {
                return serde_json::to_vec(
                    &json!({ "ok": false, "invalidKey": "effort", "options": Value::Null }),
                )
                .ok();
            };
            let Some(fb) = fallback.as_bool() else {
                return serde_json::to_vec(
                    &json!({ "ok": false, "invalidKey": "fallback", "options": Value::Null }),
                )
                .ok();
            };
            let options = QOptions {
                pace_ms: vals[0],
                rate_seconds: vals[1],
                balance_minutes: vals[2],
                refresh_minutes: vals[3],
                login_minutes: vals[4],
                effort: eff.to_owned(),
                fallback: fb,
            };
            json!({ "ok": true, "invalidKey": Value::Null, "options": options })
        }
        Request::HttpFailure {
            status,
            empty_balance,
            has_retried,
            has_next,
            retry_after_seconds,
            failures,
            rate_seconds,
            balance_minutes,
            now,
        } => {
            if !empty_balance && !matches!(status, 401 | 429) {
                json!({
                    "action": "return",
                    "clearSession": false,
                    "nextFailures": failures,
                    "cooldownUntil": Value::Null,
                })
            } else if status == 401 {
                json!({
                    "action": if !has_retried { "retry_auth" } else if has_next { "rotate" } else { "return" },
                    "clearSession": true,
                    "nextFailures": failures,
                    "cooldownUntil": Value::Null,
                })
            } else {
                let next_failures = if empty_balance {
                    failures.saturating_add(1)
                } else {
                    failures
                };
                let retry = if retry_after_seconds.is_finite() {
                    retry_after_seconds
                } else {
                    0.0
                };
                let exp = next_failures.saturating_sub(1).min(20);
                let seconds = if !empty_balance {
                    rate_seconds.max(0) as f64
                } else {
                    let base = (balance_minutes.max(0) as f64) * 60.0 * (1_u64 << exp) as f64;
                    base.min(3600.0)
                };
                let wait_ms = (seconds.max(retry) * 1000.0).min(i64::MAX as f64 / 2.0) as i64;
                json!({
                    "action": if has_next { "rotate" } else { "return" },
                    "clearSession": false,
                    "nextFailures": next_failures,
                    "cooldownUntil": now.saturating_add(wait_ms),
                })
            }
        }
        Request::Health { accounts } => {
            let mut healthy = 0usize;
            let mut low_credit = 0usize;
            let mut zero_credit = 0usize;
            let mut reauth = 0usize;
            for a in &accounts {
                if a.usable {
                    healthy += 1;
                }
                if a.disabled {
                    reauth += 1;
                }
                if let Some(c) = a.credits.filter(|v| v.is_finite()) {
                    if c > 0.0 && c < 10.0 {
                        low_credit += 1;
                    } else if c == 0.0 {
                        zero_credit += 1;
                    }
                }
            }
            json!({
                "healthy": healthy,
                "total": accounts.len(),
                "lowCredit": low_credit,
                "zeroCredit": zero_credit,
                "reauth": reauth,
            })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_qwenwork_policy_v1(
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
    fn validates_options_and_rejects_out_of_range() {
        let ok = eval(json!({
            "op":"validate_options","paceMs":500,"rateSeconds":30,"balanceMinutes":10,
            "refreshMinutes":15,"loginMinutes":5,"effort":"high","fallback":true
        }));
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["options"]["effort"], "high");

        let bad = eval(json!({
            "op":"validate_options","paceMs":50,"rateSeconds":30,"balanceMinutes":10,
            "refreshMinutes":15,"loginMinutes":5,"effort":"high","fallback":true
        }));
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["invalidKey"], "paceMs");
    }

    #[test]
    fn handles_401_retry_and_empty_balance_backoff() {
        let auth = eval(json!({
            "op":"http_failure","status":401,"emptyBalance":false,"hasRetried":false,
            "hasNext":true,"retryAfterSeconds":0,"failures":0,"rateSeconds":30,"balanceMinutes":10,"now":1000
        }));
        assert_eq!(auth["action"], "retry_auth");
        assert_eq!(auth["clearSession"], true);

        let empty = eval(json!({
            "op":"http_failure","status":402,"emptyBalance":true,"hasRetried":false,
            "hasNext":true,"retryAfterSeconds":0,"failures":1,"rateSeconds":30,"balanceMinutes":10,"now":1000
        }));
        assert_eq!(empty["action"], "rotate");
        assert_eq!(empty["nextFailures"], 2);
        assert_eq!(empty["cooldownUntil"], 1_201_000);
    }
}
