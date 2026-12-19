//! Freebuff session gate, admission outcome, and upstream attempt failure policies.
//! No tokens, instance IDs, account IDs, or raw error strings enter this module.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Gate {
        #[serde(rename = "statusCode")]
        status_code: Option<u16>,
        #[serde(rename = "errorCode")]
        error_code: Option<String>,
    },
    Admission {
        status: String,
        #[serde(rename = "hasInstanceId")]
        has_instance_id: bool,
        #[serde(rename = "hasCurrentInstanceId")]
        has_current_instance_id: bool,
        #[serde(rename = "hadTakeover")]
        had_takeover: bool,
    },
    AttemptFailure {
        #[serde(rename = "statusCode")]
        status_code: Option<u16>,
        #[serde(rename = "errorCode")]
        error_code: Option<String>,
        #[serde(rename = "hadActiveSession")]
        had_active_session: bool,
        #[serde(rename = "hasMore")]
        has_more: bool,
        aborted: bool,
    },
    RouteCheck {
        #[serde(rename = "statusCode")]
        status_code: Option<u16>,
    },
}

fn gate(status_code: Option<u16>, error_code: Option<&str>) -> Option<&'static str> {
    match (error_code, status_code) {
        (Some("session_expired"), None | Some(410)) => Some("session_expired"),
        (Some("waiting_room_required"), None | Some(428)) => Some("waiting_room_required"),
        (Some("session_superseded"), None | Some(409)) => Some("session_superseded"),
        _ => None,
    }
}

pub(super) fn run(req: Request) -> Value {
    match req {
        Request::Gate {
            status_code,
            error_code,
        } => json!({ "gate": gate(status_code, error_code.as_deref()) }),
        Request::Admission {
            status,
            has_instance_id,
            has_current_instance_id,
            had_takeover,
        } => match status.as_str() {
            "active" if has_instance_id => json!({ "outcome": "active", "httpStatus": null }),
            "disabled" | "country_blocked" | "banned" => {
                json!({ "outcome": "error", "httpStatus": 403 })
            }
            "model_locked" | "model_unavailable" => {
                json!({ "outcome": "error", "httpStatus": 409 })
            }
            "premium_slot_taken"
            | "purchase_claim_released"
            | "purchase_in_use"
            | "purchase_capacity" => {
                if has_current_instance_id && !had_takeover && status != "purchase_claim_released" {
                    json!({ "outcome": "takeover", "httpStatus": null })
                } else {
                    json!({ "outcome": "conflict", "httpStatus": 409 })
                }
            }
            "rate_limited" | "spend_limited" | "ip_capped" => {
                json!({ "outcome": "error", "httpStatus": 429 })
            }
            "queued" => json!({ "outcome": "queued", "httpStatus": 429 }),
            _ => json!({ "outcome": "inactive", "httpStatus": 503 }),
        },
        Request::AttemptFailure {
            status_code,
            error_code,
            had_active_session,
            has_more,
            aborted,
        } => {
            let gate_code = gate(status_code, error_code.as_deref());
            let release_session = status_code == Some(403)
                && error_code.as_deref() == Some("free_mode_cli_required")
                && !had_active_session;
            let clear_active = !release_session && gate_code.is_some();
            let cooldown_seconds = match status_code {
                Some(401 | 403 | 429) => Some(120_u32),
                _ => None,
            };
            let retryable = match status_code {
                Some(401 | 403 | 429) => true,
                Some(code) if code >= 500 => true,
                None => true,
                _ => false,
            };
            json!({
                "gate": gate_code,
                "releaseSession": release_session,
                "clearActive": clear_active,
                "cooldownSeconds": cooldown_seconds,
                "retry": retryable && !aborted && has_more,
            })
        }
        Request::RouteCheck { status_code } => match status_code {
            Some(401 | 403) => json!({ "chat": "refused" }),
            Some(429) => json!({ "chat": "busy" }),
            _ => json!({ "chat": "unknown" }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_and_admission_match_contract() {
        assert_eq!(
            gate(Some(410), Some("session_expired")),
            Some("session_expired")
        );
        assert_eq!(gate(Some(500), Some("session_expired")), None);
        assert_eq!(
            gate(None, Some("waiting_room_required")),
            Some("waiting_room_required")
        );
        assert_eq!(
            run(Request::Admission {
                status: "purchase_in_use".into(),
                has_instance_id: false,
                has_current_instance_id: true,
                had_takeover: false,
            })["outcome"],
            "takeover"
        );
        assert_eq!(
            run(Request::Admission {
                status: "purchase_claim_released".into(),
                has_instance_id: false,
                has_current_instance_id: true,
                had_takeover: false,
            })["outcome"],
            "conflict"
        );
    }

    #[test]
    fn attempt_failure_separates_release_clear_and_retry() {
        let out = run(Request::AttemptFailure {
            status_code: Some(403),
            error_code: Some("free_mode_cli_required".into()),
            had_active_session: false,
            has_more: true,
            aborted: false,
        });
        assert_eq!(out["releaseSession"], true);
        assert_eq!(out["clearActive"], false);
        assert_eq!(out["cooldownSeconds"], 120);
        assert_eq!(out["retry"], true);

        let sup = run(Request::AttemptFailure {
            status_code: Some(409),
            error_code: Some("session_superseded".into()),
            had_active_session: true,
            has_more: true,
            aborted: false,
        });
        assert_eq!(sup["clearActive"], true);
        assert_eq!(sup["cooldownSeconds"], Value::Null);
        assert_eq!(sup["retry"], false);
    }
}
