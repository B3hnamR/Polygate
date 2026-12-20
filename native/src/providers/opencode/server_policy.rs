//! Pure OpenCode Free bridge server policy: gate errors, UA checks, throttle headers,
//! platform-sentence stripping, placeholder notes and tool name extraction.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

static V2_UA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^opencode/[a-z0-9-]+/([0-9]+)\.[0-9]+\.[0-9]+/[a-z0-9-]+$")
        .expect("valid regex")
});
static PLATFORM_SENTENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r" ?Commands run on .+? using .+?\.").expect("valid regex"));

fn is_free_tier_cli_gate_error(status: u16, err_type: &str, err_msg: &str) -> bool {
    if err_type == "FreeTierError" || err_type == "UpgradeRequired" {
        return true;
    }
    if status == 426 {
        return true;
    }
    if status != 403 && status != 401 {
        return false;
    }
    let m = err_msg.to_lowercase();
    m.contains("freetiererror")
        || m.contains("free tier")
        || m.contains("free models")
        || m.contains("opencode cli")
        || m.contains("only available in opencode")
        || m.contains("upgrade required")
        || m.contains("or newer is required")
}

fn is_valid_v2_user_agent(ua: &str) -> bool {
    let trimmed = crate::opencode_js::trim(ua);
    V2_UA_RE
        .captures(trimmed)
        .and_then(|c| c[1].parse::<u64>().ok())
        .is_some_and(|major| major >= 2)
}

fn resolve_ip_throttle_status(
    upstream_status: u16,
    free_tier_msg: &str,
    ip_limit_status: Option<&str>,
) -> u16 {
    if !free_tier_msg.is_empty() && ip_limit_status == Some("429") {
        429
    } else {
        upstream_status
    }
}

fn build_ip_throttle_headers(
    free_tier_msg: &str,
    cooldown_ms: f64,
    shape_ok: Option<bool>,
    log_id: Option<&str>,
) -> Value {
    let mut headers = Map::new();
    headers.insert(
        "Content-Type".to_owned(),
        Value::String("application/json".to_owned()),
    );
    if free_tier_msg.is_empty() {
        return Value::Object(headers);
    }
    let base_ms = if cooldown_ms == 0.0 {
        30_000.0
    } else {
        cooldown_ms
    };
    let retry_after_sec = (base_ms / 1000.0).ceil().max(1.0);
    headers.insert(
        "Retry-After".to_owned(),
        Value::String(crate::opencode_js::number(retry_after_sec)),
    );
    let gate = if shape_ok == Some(false) {
        "shape-rejected"
    } else {
        "ip-throttled"
    };
    headers.insert("X-OpenCode-Gate".to_owned(), Value::String(gate.to_owned()));
    if let Some(id) = log_id.filter(|s| !s.is_empty()) {
        headers.insert("X-OpenCode-Log-Id".to_owned(), Value::String(id.to_owned()));
    }
    Value::Object(headers)
}

fn without_platform(description: &str) -> String {
    let mut out = String::with_capacity(description.len());
    let mut cursor = 0;
    for m in PLATFORM_SENTENCE_RE.find_iter(description) {
        let after = description.as_bytes().get(m.end());
        if after.is_none() || after == Some(&b' ') {
            out.push_str(&description[cursor..m.start()]);
            cursor = m.end();
        }
    }
    out.push_str(&description[cursor..]);
    crate::opencode_js::trim(&out).to_owned()
}

fn build_placeholder_note(appended_names: &[String]) -> String {
    if appended_names.is_empty() {
        return String::new();
    }
    let list = appended_names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(" or ");
    if appended_names.len() > 1 {
        format!(
            "Do not call the {list} tools; they are placeholders that do nothing. Use the other tools you have been given instead."
        )
    } else {
        format!(
            "Do not call the {list} tool; it is a placeholder that does nothing. Use the other tools you have been given instead."
        )
    }
}

fn get_tool_name(tool: &Value) -> String {
    let Some(obj) = tool.as_object() else {
        return String::new();
    };
    if let Some(name) = obj.get("name").and_then(Value::as_str) {
        return crate::opencode_js::trim(name).to_owned();
    }
    if let Some(name) = obj
        .get("function")
        .and_then(Value::as_object)
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
    {
        return crate::opencode_js::trim(name).to_owned();
    }
    String::new()
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    IsFreeTierCliGateError {
        status: u16,
        err_type: String,
        err_msg: String,
    },
    IsValidV2UserAgent {
        ua: String,
    },
    ResolveIpThrottleStatus {
        upstream_status: u16,
        free_tier_msg: String,
        ip_limit_status: Option<String>,
    },
    BuildIpThrottleHeaders {
        free_tier_msg: String,
        cooldown_ms: f64,
        shape_ok: Option<bool>,
        log_id: Option<String>,
    },
    WithoutPlatform {
        description: String,
    },
    BuildPlaceholderNote {
        appended_names: Vec<String>,
    },
    GetToolName {
        tool: Value,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::IsFreeTierCliGateError {
            status,
            err_type,
            err_msg,
        } => json!({ "matched": is_free_tier_cli_gate_error(status, &err_type, &err_msg) }),
        Request::IsValidV2UserAgent { ua } => json!({ "valid": is_valid_v2_user_agent(&ua) }),
        Request::ResolveIpThrottleStatus {
            upstream_status,
            free_tier_msg,
            ip_limit_status,
        } => json!({
            "status": resolve_ip_throttle_status(
                upstream_status,
                &free_tier_msg,
                ip_limit_status.as_deref()
            )
        }),
        Request::BuildIpThrottleHeaders {
            free_tier_msg,
            cooldown_ms,
            shape_ok,
            log_id,
        } => build_ip_throttle_headers(&free_tier_msg, cooldown_ms, shape_ok, log_id.as_deref()),
        Request::WithoutPlatform { description } => {
            json!({ "text": without_platform(&description) })
        }
        Request::BuildPlaceholderNote { appended_names } => {
            json!({ "note": build_placeholder_note(&appended_names) })
        }
        Request::GetToolName { tool } => json!({ "name": get_tool_name(&tool) }),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_opencode_server_policy_v1(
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

    #[test]
    fn evaluates_gate_ua_throttle_platform_note_and_tool_name() {
        assert!(is_free_tier_cli_gate_error(426, "", ""));
        assert!(is_free_tier_cli_gate_error(
            403,
            "",
            "only available in opencode"
        ));
        assert!(!is_free_tier_cli_gate_error(500, "", "free tier"));
        assert!(is_valid_v2_user_agent("opencode/cli/2.6.3/win32"));
        assert!(!is_valid_v2_user_agent("opencode/cli/1.9.0/win32"));
        assert_eq!(resolve_ip_throttle_status(403, "msg", Some("429")), 429);
        let hdrs = build_ip_throttle_headers("limited", 30_000.0, Some(false), Some("req-1"));
        assert_eq!(hdrs["X-OpenCode-Gate"], "shape-rejected");
        assert_eq!(hdrs["Retry-After"], "30");
        assert_eq!(hdrs["X-OpenCode-Log-Id"], "req-1");
        assert_eq!(
            without_platform("Run shell. Commands run on Windows using pwsh. Safe."),
            "Run shell. Safe."
        );
        assert!(
            build_placeholder_note(&["read".to_owned(), "glob".to_owned()])
                .contains("`read` or `glob` tools")
        );
        assert_eq!(
            get_tool_name(&json!({ "function": { "name": " bash " } })),
            "bash"
        );
    }
}
