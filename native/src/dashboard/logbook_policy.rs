//! Dashboard logbook action labels, console tag classification, and query parsing.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[path = "log_actions.rs"]
mod actions;
use actions::{action_for, ATTEMPT_SUFFIX};

static CONSOLE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\[([a-z][\w -]{0,30})\]\s*").expect("valid regex"));

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    AdminAction {
        path: String,
    },
    ParseConsoleLine {
        line: String,
    },
    ParseLogQuery {
        level: Option<String>,
        source: Option<String>,
        q: Option<String>,
        from: Option<String>,
        to: Option<String>,
        before: Option<String>,
        after: Option<String>,
        limit: Option<String>,
    },
}

fn parse_pos_int(raw: Option<String>) -> Value {
    let Some(s) = raw else {
        return Value::Null;
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Value::Null;
    }
    let Ok(n) = trimmed.parse::<f64>() else {
        return Value::Null;
    };
    if n.is_finite() && n > 0.0 {
        json!(n.floor())
    } else {
        Value::Null
    }
}

fn split_list(raw: Option<String>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn truncate_utf16(s: &str, max: usize) -> String {
    let mut units = 0;
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > max {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    s[..end].to_owned()
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::AdminAction { path } => match action_for(&path) {
            Some((source, action)) => {
                let attempted = ATTEMPT_SUFFIX.replace(action, "");
                json!({
                    "found": true,
                    "source": source,
                    "action": action,
                    "attempted": attempted,
                })
            }
            None => json!({ "found": false }),
        },
        Request::ParseConsoleLine { line } => {
            if line.starts_with('{') {
                json!({ "skip": true, "source": "", "message": "" })
            } else if let Some(caps) = CONSOLE_TAG.captures(&line) {
                let tag = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let full_len = caps.get(0).map(|m| m.end()).unwrap_or(0);
                let source = match tag.to_lowercase().as_str() {
                    "opencode-free-bridge" => "providers",
                    "catalog" => "models",
                    "state" => "gateway",
                    _ => tag,
                };
                json!({ "skip": false, "source": source, "message": &line[full_len..] })
            } else {
                json!({ "skip": false, "source": "gateway", "message": line })
            }
        }
        Request::ParseLogQuery {
            level,
            source,
            q,
            from,
            to,
            before,
            after,
            limit,
        } => {
            let levels: Vec<String> = split_list(level)
                .into_iter()
                .filter(|l| matches!(l.as_str(), "info" | "warn" | "error"))
                .collect();
            let sources: Vec<String> = split_list(source)
                .into_iter()
                .map(|s| truncate_utf16(&s, 40))
                .collect();
            let q_val = q
                .map(|s| truncate_utf16(s.trim(), 200))
                .filter(|s| !s.is_empty())
                .map(Value::String)
                .unwrap_or(Value::Null);
            json!({
                "levels": levels,
                "sources": sources,
                "q": q_val,
                "from": parse_pos_int(from),
                "to": parse_pos_int(to),
                "before": parse_pos_int(before),
                "after": parse_pos_int(after),
                "limit": parse_pos_int(limit),
            })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logbook_policy_v1(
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
    fn maps_admin_actions_console_tags_and_log_queries() {
        let act = eval(json!({"op":"admin_action","path":"/admin/settings"}));
        assert_eq!(act["found"], true);
        assert_eq!(act["source"], "settings");
        assert_eq!(act["attempted"], "Gateway settings");
        assert_eq!(
            eval(json!({"op":"admin_action","path":"/admin/unknown"}))["found"],
            false
        );
        let tag = eval(json!({"op":"parse_console_line","line":"[catalog] refreshed"}));
        assert_eq!(tag["skip"], false);
        assert_eq!(tag["source"], "models");
        assert_eq!(tag["message"], "refreshed");
        assert_eq!(
            eval(json!({"op":"parse_console_line","line":"{\"ok\":true}"}))["skip"],
            true
        );
        let query = eval(json!({
            "op": "parse_log_query",
            "level": "WARN,bogus,info",
            "source": "WARP, models",
            "q": "  timeout  ",
            "from": "100.9",
            "to": "0",
            "before": null,
            "after": "bad",
            "limit": "50"
        }));
        assert_eq!(query["levels"], json!(["warn", "info"]));
        assert_eq!(query["sources"], json!(["warp", "models"]));
        assert_eq!(query["q"], "timeout");
        assert_eq!(query["from"], 100.0);
        assert!(query["to"].is_null());
        assert_eq!(query["limit"], 50.0);
    }
}
