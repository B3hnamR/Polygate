//! DeepAI upstream error classification, retry, readiness, and quota policy.
//! Receives only numeric codes, enum flags, and timestamps; no keys or raw bodies.
use serde::Deserialize;
use serde_json::json;

pub(super) const ERROR_STALE_MS: i64 = 10 * 60_000;
pub(super) const ZERO_QUOTA_STALE_MS: i64 = 15 * 60_000;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ClassifyUpstream {
        status: u16,
        code: String,
        #[serde(rename = "dailyQuota")]
        daily_quota: bool,
        #[serde(rename = "desktopShape400")]
        desktop_shape_400: bool,
        #[serde(rename = "isChatCompletions")]
        is_chat_completions: bool,
    },
    IsTransient {
        status: u16,
        code: String,
        #[serde(rename = "dailyQuota")]
        daily_quota: bool,
    },
    SameAccountRetryable {
        status: u16,
    },
    RetryAfterMs {
        seconds: Option<i64>,
        #[serde(rename = "fallbackMs")]
        fallback_ms: i64,
    },
    AccountReady {
        present: bool,
        enabled: bool,
        status: String,
        #[serde(rename = "quotaUntil")]
        quota_until: Option<i64>,
        #[serde(rename = "lastErrAt")]
        last_err_at: Option<i64>,
        now: i64,
    },
    AccountDegraded {
        present: bool,
        enabled: bool,
        status: String,
        #[serde(rename = "lastErrAt")]
        last_err_at: Option<i64>,
        now: i64,
    },
    HasQuota {
        present: bool,
        #[serde(rename = "theosEnabled")]
        theos_enabled: bool,
        balance: Option<f64>,
        #[serde(rename = "refreshMs")]
        refresh_ms: Option<i64>,
        #[serde(rename = "checkedAt")]
        checked_at: Option<i64>,
        now: i64,
    },
    NoAccount {
        #[serde(rename = "totalAccounts")]
        total_accounts: usize,
        #[serde(rename = "inGroup")]
        in_group: Vec<GroupAccount>,
        #[serde(rename = "requireQuota")]
        require_quota: bool,
        now: i64,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupAccount {
    enabled: bool,
    blocked: bool,
    quota_until: Option<i64>,
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ClassifyUpstream {
            status,
            code,
            daily_quota,
            desktop_shape_400,
            is_chat_completions,
        } => {
            let action = match code.as_str() {
                "email_unverified" => "block_and_retry",
                "social_login_required" => "block_and_return",
                "machine_required" => "return",
                _ if status == 426 || code == "lane_version_unsupported" => "probe_lane",
                _ if code == "theos_exhausted" || daily_quota => "quota_exhausted",
                _ if status == 409 && code == "session_busy" => "wait_capacity",
                _ if is_chat_completions && desktop_shape_400 => "shape_fallback",
                _ if matches!(status, 401 | 403 | 429) || status >= 500 => "retry_other",
                _ => "return",
            };
            json!({ "action": action })
        }
        Request::IsTransient {
            status,
            code,
            daily_quota,
        } => {
            let transient = if daily_quota {
                false
            } else if matches!(status, 408 | 425 | 429)
                || status >= 500
                || (status == 409 && code == "session_busy")
            {
                true
            } else {
                code == "check_in_refused"
            };
            json!({ "transient": transient })
        }
        Request::SameAccountRetryable { status } => {
            json!({ "retryable": matches!(status, 500 | 502 | 503 | 504) })
        }
        Request::RetryAfterMs {
            seconds,
            fallback_ms,
        } => {
            let ms = match seconds {
                Some(sec) => sec.saturating_mul(1000).clamp(1000, 30_000),
                None => fallback_ms,
            };
            json!({ "ms": ms })
        }
        Request::AccountReady {
            present,
            enabled,
            status,
            quota_until,
            last_err_at,
            now,
        } => {
            let ready = if !present
                || !enabled
                || status == "blocked"
                || quota_until.is_some_and(|u| u > now)
            {
                false
            } else if status != "error" {
                true
            } else {
                last_err_at.is_none_or(|t| t == 0 || (now - t) >= ERROR_STALE_MS)
            };
            json!({ "ready": ready })
        }
        Request::AccountDegraded {
            present,
            enabled,
            status,
            last_err_at,
            now,
        } => {
            let degraded = present
                && enabled
                && status == "error"
                && last_err_at.is_some_and(|t| t != 0 && (now - t) < ERROR_STALE_MS);
            json!({ "degraded": degraded })
        }
        Request::HasQuota {
            present,
            theos_enabled,
            balance,
            refresh_ms,
            checked_at,
            now,
        } => {
            let ok = if !present || !theos_enabled {
                true
            } else {
                match balance.filter(|b| b.is_finite()) {
                    None => true,
                    Some(v) if v > 0.0 => true,
                    Some(v) if v < 0.0 => refresh_ms.is_none_or(|r| r == 0 || now >= r),
                    Some(_) => match checked_at {
                        Some(t) if t > 0 => (now - t) > ZERO_QUOTA_STALE_MS,
                        _ => true,
                    },
                }
            };
            json!({ "hasQuota": ok })
        }
        Request::NoAccount {
            total_accounts,
            in_group,
            require_quota,
            now,
        } => {
            let (reason, status, kind) = if total_accounts == 0 {
                ("empty", 503, "models_unavailable")
            } else if in_group.is_empty() {
                ("group_empty", 503, "models_unavailable")
            } else if in_group.iter().all(|a| !a.enabled) {
                ("all_disabled", 503, "models_unavailable")
            } else if in_group.iter().all(|a| !a.enabled || a.blocked) {
                ("all_blocked", 403, "account_blocked")
            } else if in_group
                .iter()
                .all(|a| !a.enabled || a.blocked || a.quota_until.is_some_and(|u| u > now))
            {
                ("all_quota_exhausted", 429, "insufficient_quota")
            } else if require_quota {
                ("no_paid_quota", 429, "insufficient_quota")
            } else {
                ("none_eligible", 503, "models_unavailable")
            };
            json!({ "reason": reason, "status": status, "type": kind })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_deepai_policy_v1(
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
    use serde_json::Value;

    fn eval(v: Value) -> Value {
        let out = convert(&serde_json::to_vec(&v).unwrap()).unwrap();
        serde_json::from_slice(&out).unwrap()
    }

    #[test]
    fn classifies_upstream_and_transient_errors() {
        assert_eq!(
            eval(
                json!({"op":"classify_upstream","status":400,"code":"x","dailyQuota":true,"desktopShape400":true,"isChatCompletions":true})
            )["action"],
            "quota_exhausted"
        );
        assert_eq!(
            eval(
                json!({"op":"classify_upstream","status":400,"code":"invalid_request_error","dailyQuota":false,"desktopShape400":true,"isChatCompletions":true})
            )["action"],
            "shape_fallback"
        );
        assert_eq!(
            eval(json!({"op":"is_transient","status":429,"code":"","dailyQuota":true}))["transient"],
            false
        );
        assert_eq!(
            eval(
                json!({"op":"is_transient","status":409,"code":"session_busy","dailyQuota":false})
            )["transient"],
            true
        );
        assert_eq!(
            eval(json!({"op":"retry_after_ms","seconds":99,"fallbackMs":2000}))["ms"],
            30_000
        );
    }

    #[test]
    fn evaluates_readiness_quota_and_no_account_reason() {
        assert_eq!(
            eval(
                json!({"op":"account_ready","present":true,"enabled":true,"status":"error","quotaUntil":null,"lastErrAt":1000,"now":1000+ERROR_STALE_MS})
            )["ready"],
            true
        );
        assert_eq!(
            eval(
                json!({"op":"has_quota","present":true,"theosEnabled":true,"balance":0.0,"refreshMs":null,"checkedAt":1000,"now":1000+ZERO_QUOTA_STALE_MS})
            )["hasQuota"],
            false
        );
        assert_eq!(
            eval(
                json!({"op":"no_account","totalAccounts":1,"inGroup":[{"enabled":true,"blocked":true,"quotaUntil":null}],"requireQuota":false,"now":1000})
            )["reason"],
            "all_blocked"
        );
    }
}
