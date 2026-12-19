//! Error explanation and notification classification policies.
//! No webhook URLs or secrets are retained; callers pass only transient inputs.
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use std::sync::LazyLock;

static FREE_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)FreeUsageLimit|Free usage limit").expect("valid regex"));
static RELAY_UNAUTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Unauthorized relay request").expect("valid regex"));
static FREE_MODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)free_mode_cli_required").expect("valid regex"));
static CHAT_MOVED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)chat_moved").expect("valid regex"));
static DISCORD_HOOK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"discord(app)?\.com/api/webhooks").expect("valid regex"));
static SLACK_HOOK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"hooks\.slack\.com").expect("valid regex"));
static ERR_TIMEOUT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)timed? ?out|TimeoutError|aborted").expect("valid regex"));
static ERR_REFUSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)FailedToOpenSocket|ECONNREFUSED|ConnectionRefused").expect("valid regex")
});
static ERR_DNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)ENOTFOUND|getaddrinfo|DNS").expect("valid regex"));
static ERR_RESET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)ECONNRESET|socket connection was closed").expect("valid regex")
});
static ERR_TLS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)certificate|TLS|SSL").expect("valid regex"));

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    HumanDuration {
        seconds: f64,
    },
    ClassifyError {
        status: u16,
        #[serde(rename = "upstreamType")]
        upstream_type: String,
        #[serde(rename = "upstreamText")]
        upstream_text: String,
        message: String,
        #[serde(rename = "hasExhausted")]
        has_exhausted: bool,
        #[serde(rename = "exhaustedRefused")]
        exhausted_refused: bool,
    },
    NoticeSource {
        title: String,
    },
    WebhookPlan {
        #[serde(rename = "webhookKind")]
        webhook_kind: String,
        level: String,
        #[serde(rename = "minLevel")]
        min_level: String,
        force: bool,
    },
    ClassifyWebhookHost {
        url: String,
    },
    WebhookErrorKind {
        raw: String,
    },
}

fn level_rank(level: &str) -> Option<usize> {
    match level {
        "info" => Some(0),
        "success" => Some(1),
        "warning" => Some(2),
        "error" => Some(3),
        _ => None,
    }
}

fn notice_source(title: &str) -> &'static str {
    let low = title.to_lowercase();
    if low.contains("warp") {
        "warp"
    } else if low.contains("https") || low.contains("certificate") {
        "https"
    } else if low.contains("prox") {
        "proxies"
    } else if low.contains("kilo") || low.contains("model") {
        "models"
    } else if low.contains("route") || low.contains("exit") {
        "routes"
    } else if low.contains("budget") || low.contains("key") {
        "keys"
    } else {
        "gateway"
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::HumanDuration { seconds } => {
            let s = if seconds.is_finite() {
                (seconds.max(0.0) + 0.5).floor() as u64
            } else {
                0
            };
            let h = s / 3600;
            let m = (s % 3600) / 60;
            let text = if h > 0 {
                format!("{h} h {m} min")
            } else if m > 0 {
                format!("{m} min")
            } else {
                format!("{s} s")
            };
            json!({ "text": text })
        }
        Request::ClassifyError {
            status,
            upstream_type,
            upstream_text,
            message,
            has_exhausted,
            exhausted_refused,
        } => {
            let combined = format!("{message}{upstream_type}");
            let code = if exhausted_refused {
                Some("relay_refused")
            } else if has_exhausted {
                Some("egress_exhausted")
            } else if status == 429 && FREE_LIMIT.is_match(&combined) {
                Some("request_refused")
            } else if status == 401 && RELAY_UNAUTH.is_match(&upstream_text) {
                Some("relay_unauthorized")
            } else if upstream_type == "free_mode_cli_required" || FREE_MODE.is_match(&message) {
                Some("free_mode_cli_required")
            } else if status == 409
                && (upstream_type == "chat_moved" || CHAT_MOVED.is_match(&message))
            {
                Some("chat_moved")
            } else if matches!(status, 401 | 403) {
                Some("exit_refused")
            } else {
                None
            };
            json!({ "code": code })
        }
        Request::NoticeSource { title } => json!({ "source": notice_source(&title) }),
        Request::WebhookPlan {
            webhook_kind,
            level,
            min_level,
            force,
        } => {
            let allow = force
                || match (level_rank(&level), level_rank(&min_level)) {
                    (Some(a), Some(b)) => a >= b,
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (None, None) => true,
                };
            let format = match webhook_kind.as_str() {
                "discord" => "discord",
                "slack" => "slack",
                _ => "generic",
            };
            json!({ "deliver": allow, "format": format })
        }
        Request::ClassifyWebhookHost { url } => {
            let kind = if DISCORD_HOOK.is_match(&url) {
                "discord"
            } else if SLACK_HOOK.is_match(&url) {
                "slack"
            } else {
                "generic"
            };
            json!({ "kind": kind })
        }
        Request::WebhookErrorKind { raw } => {
            let kind = if ERR_TIMEOUT.is_match(&raw) {
                "timeout"
            } else if ERR_REFUSED.is_match(&raw) {
                "refused"
            } else if ERR_DNS.is_match(&raw) {
                "dns"
            } else if ERR_RESET.is_match(&raw) {
                "reset"
            } else if ERR_TLS.is_match(&raw) {
                "tls"
            } else {
                "other"
            };
            json!({ "kind": kind })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_explain_policy_v1(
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
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn classifies_errors_durations_and_notifications() {
        assert_eq!(
            eval(json!({"op":"human_duration","seconds":3665.0}))["text"],
            "1 h 1 min"
        );
        assert_eq!(
            eval(
                json!({"op":"classify_error","status":403,"upstreamType":"free_mode_cli_required","upstreamText":"","message":"","hasExhausted":false,"exhaustedRefused":false})
            )["code"],
            "free_mode_cli_required"
        );
        assert_eq!(
            eval(
                json!({"op":"classify_error","status":409,"upstreamType":"chat_moved","upstreamText":"","message":"","hasExhausted":false,"exhaustedRefused":false})
            )["code"],
            "chat_moved"
        );
        assert_eq!(
            eval(json!({"op":"notice_source","title":"WARP dropped"}))["source"],
            "warp"
        );
        assert_eq!(
            eval(
                json!({"op":"webhook_plan","webhookKind":"slack","level":"info","minLevel":"warning","force":false})
            )["deliver"],
            false
        );
        assert_eq!(
            eval(json!({"op":"webhook_error_kind","raw":"ECONNREFUSED"}))["kind"],
            "refused"
        );
    }
}
