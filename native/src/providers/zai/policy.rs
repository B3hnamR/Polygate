//! Z.ai plan eligibility, quota cap, and pool state policy.
//! Receives only numeric timestamps, booleans, and status codes; no credentials or messages.
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const WINDOW_GRACE_MS: i64 = 30_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanInput {
    status: String,
    starts_at: Option<i64>,
    ends_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuotaInput {
    starts_at: Option<i64>,
    resets_at: Option<i64>,
    remaining: Option<f64>,
    pending_starts_at: Option<i64>,
    pending_remaining: Option<f64>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    IsQuotaCap {
        code: String,
    },
    PlanActive {
        plans: Vec<PlanInput>,
        now: i64,
    },
    ModelEligible {
        plans: Vec<PlanInput>,
        #[serde(rename = "hasQuotas")]
        has_quotas: bool,
        quota: Option<QuotaInput>,
        now: i64,
    },
    ModelCapped {
        blocked: bool,
        #[serde(rename = "exhaustedUntil")]
        exhausted_until: Option<i64>,
        #[serde(rename = "capReleaseAt")]
        cap_release_at: Option<i64>,
        now: i64,
    },
    PlanLost {
        #[serde(rename = "deathReason")]
        death_reason: String,
        #[serde(rename = "checkedAt")]
        checked_at: Option<i64>,
        #[serde(rename = "hasQuotaCheckError")]
        has_quota_check_error: bool,
        #[serde(rename = "planCount")]
        plan_count: usize,
        #[serde(rename = "quotaCount")]
        quota_count: usize,
    },
    TrulyDead {
        suspended: bool,
        #[serde(rename = "hasNonExhaustedProblem")]
        has_non_exhausted_problem: bool,
        #[serde(rename = "expiresAt")]
        expires_at: Option<i64>,
        plans: Vec<PlanInput>,
        #[serde(rename = "planLost")]
        plan_lost: bool,
        now: i64,
    },
    PoolState {
        suspended: bool,
        enabled: bool,
        #[serde(rename = "problemKind")]
        problem_kind: String,
        #[serde(rename = "expiresAt")]
        expires_at: Option<i64>,
        plans: Vec<PlanInput>,
        #[serde(rename = "planLost")]
        plan_lost: bool,
        quotas: Vec<QuotaInput>,
        #[serde(rename = "cooldownUntil")]
        cooldown_until: Option<i64>,
        #[serde(rename = "suspendedUntil")]
        suspended_until: Option<i64>,
        now: i64,
    },
}

fn plan_active(plans: &[PlanInput], now: i64) -> bool {
    if plans.is_empty() {
        return true;
    }
    plans.iter().any(|p| {
        p.status == "active"
            && p.starts_at.is_none_or(|s| s == 0 || s <= now)
            && p.ends_at.is_none_or(|e| e == 0 || e > now)
    })
}

fn quota_eligible(q: &QuotaInput, now: i64) -> bool {
    let starts = q.starts_at.unwrap_or(0);
    if starts > now.saturating_add(WINDOW_GRACE_MS) {
        return false;
    }
    let pending_start = q.pending_starts_at.unwrap_or(0);
    q.remaining.unwrap_or(0.0) > 0.0
        || q.resets_at.is_some_and(|r| r != 0 && r <= now)
        || (pending_start > 0 && pending_start <= now && q.pending_remaining.unwrap_or(0.0) > 0.0)
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::IsQuotaCap { code } => {
            let cap = matches!(
                code.as_str(),
                "WINDOW_CLOSED" | "MODEL_CAPPED" | "11113" | "1005" | "http_402" | "402"
            );
            json!({ "quotaCap": cap })
        }
        Request::PlanActive { plans, now } => json!({ "active": plan_active(&plans, now) }),
        Request::ModelEligible {
            plans,
            has_quotas,
            quota,
            now,
        } => {
            let ok = if !plan_active(&plans, now) {
                false
            } else if !has_quotas {
                true
            } else {
                quota.as_ref().is_some_and(|q| quota_eligible(q, now))
            };
            json!({ "eligible": ok })
        }
        Request::ModelCapped {
            blocked,
            exhausted_until,
            cap_release_at,
            now,
        } => {
            let capped = blocked
                || exhausted_until.is_some_and(|t| t > now)
                || cap_release_at.is_some_and(|t| t > now);
            json!({ "capped": capped })
        }
        Request::PlanLost {
            death_reason,
            checked_at,
            has_quota_check_error,
            plan_count,
            quota_count,
        } => {
            let lost = death_reason == "plan_lost"
                || (checked_at.is_some_and(|t| t > 0)
                    && !has_quota_check_error
                    && plan_count == 0
                    && quota_count == 0);
            json!({ "planLost": lost })
        }
        Request::TrulyDead {
            suspended,
            has_non_exhausted_problem,
            expires_at,
            plans,
            plan_lost,
            now,
        } => {
            let dead = suspended
                || has_non_exhausted_problem
                || expires_at.is_some_and(|e| e != 0 && e <= now)
                || (!plans.is_empty() && !plan_active(&plans, now))
                || plan_lost;
            json!({ "dead": dead })
        }
        Request::PoolState {
            suspended,
            enabled,
            problem_kind,
            expires_at,
            plans,
            plan_lost,
            quotas,
            cooldown_until,
            suspended_until,
            now,
        } => {
            let state = if suspended || !enabled {
                "dead"
            } else if problem_kind == "exhausted" {
                "exhausted"
            } else if problem_kind == "other" {
                "dead"
            } else if expires_at.is_some_and(|e| e != 0 && e <= now) {
                "dead"
            } else if !plans.is_empty() && !plan_active(&plans, now) {
                "dead"
            } else if plan_lost {
                "dead"
            } else if !quotas.is_empty() {
                let active = plan_active(&plans, now);
                let any_usable = quotas.iter().any(|q| {
                    (active && quota_eligible(q, now))
                        || q.resets_at.is_some_and(|r| r > now)
                        || q.starts_at.is_some_and(|s| s > now)
                        || (q.pending_starts_at.is_some_and(|p| p > now)
                            && q.pending_remaining.unwrap_or(0.0) > 0.0)
                });
                if !any_usable {
                    "exhausted"
                } else if cooldown_until.is_some_and(|t| t > now)
                    || suspended_until.is_some_and(|t| t > now)
                {
                    "cooling"
                } else {
                    "ready"
                }
            } else if cooldown_until.is_some_and(|t| t > now)
                || suspended_until.is_some_and(|t| t > now)
            {
                "cooling"
            } else {
                "ready"
            };
            json!({ "state": state })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_zai_policy_v1(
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
    fn enforces_window_grace_and_pool_states() {
        assert_eq!(
            eval(json!({
                "op":"model_eligible","plans":[],"hasQuotas":true,
                "quota":{"startsAt":1000+WINDOW_GRACE_MS,"resetsAt":null,"remaining":5.0,"pendingStartsAt":null,"pendingRemaining":null},
                "now":1000
            }))["eligible"],
            true
        );
        assert_eq!(
            eval(json!({
                "op":"pool_state","suspended":false,"enabled":true,"problemKind":"none",
                "expiresAt":null,"plans":[],"planLost":false,
                "quotas":[{"startsAt":null,"resetsAt":null,"remaining":0.0,"pendingStartsAt":5000,"pendingRemaining":1.0}],
                "cooldownUntil":null,"suspendedUntil":null,"now":1000
            }))["state"],
            "ready"
        );
        assert_eq!(
            eval(json!({
                "op":"pool_state","suspended":false,"enabled":true,"problemKind":"exhausted",
                "expiresAt":null,"plans":[],"planLost":false,"quotas":[],
                "cooldownUntil":null,"suspendedUntil":null,"now":1000
            }))["state"],
            "exhausted"
        );
    }
}
