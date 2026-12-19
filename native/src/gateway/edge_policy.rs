//! Gateway exhaustion, OpenCode tool trimming, and chain validation policies.
//! Receives only numeric codes, tool names, and chain metadata; no keys or prompts.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

pub(super) const DAY_SEC: i64 = 86_400;
pub(super) const MAX_STEPS: usize = 8;

static FREE_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)FreeUsageLimit|Free usage limit").expect("valid regex"));
static CHAIN_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,39}$").expect("valid regex"));

const AUTO_STEPS: &[&str] = &["auto", "auto:smart", "auto:fast"];
const CORE_TOOLS: &[&str] = &[
    "bash",
    "shell",
    "read",
    "edit",
    "write",
    "glob",
    "grep",
    "list",
    "patch",
    "apply_patch",
    "multiedit",
    "webfetch",
    "websearch",
    "codesearch",
    "task",
    "todowrite",
    "todoread",
    "skill",
    "question",
    "lsp",
    "batch",
    "invalid",
];

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Exhaustion {
        status: u16,
        seconds: i64,
        text: String,
        now: i64,
    },
    ToolTrim {
        #[serde(rename = "toolNames")]
        tool_names: Vec<String>,
        required: Vec<String>,
    },
    ValidateChain {
        name: String,
        #[serde(rename = "collidesModel")]
        collides_model: bool,
        #[serde(rename = "collidesChain")]
        collides_chain: bool,
        steps: Vec<String>,
        #[serde(rename = "knownMask")]
        known_mask: Vec<bool>,
        description: String,
        #[serde(rename = "enabledValid")]
        enabled_valid: bool,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::Exhaustion {
            status,
            seconds,
            text,
            now,
        } => {
            if status != 429 || !FREE_LIMIT.is_match(&text) || seconds <= 0 {
                json!({ "exhausted": false, "until": Value::Null, "seconds": Value::Null })
            } else {
                let capped = seconds.min(DAY_SEC);
                json!({
                    "exhausted": true,
                    "until": now.saturating_add(capped.saturating_mul(1000)),
                    "seconds": capped,
                })
            }
        }
        Request::ToolTrim {
            tool_names,
            required,
        } => {
            let core: HashSet<&str> = CORE_TOOLS.iter().copied().collect();
            let req: HashSet<&str> = required.iter().map(String::as_str).collect();
            let mut keep = Vec::new();
            let mut dropped = Vec::new();
            let mut kept_names = HashSet::new();
            for (i, name) in tool_names.iter().enumerate() {
                if core.contains(name.as_str()) || req.contains(name.as_str()) {
                    keep.push(i);
                    kept_names.insert(name.as_str());
                } else {
                    dropped.push(name.clone());
                }
            }
            let missing_required = req.iter().any(|r| !kept_names.contains(r));
            if keep.is_empty() || keep.len() == tool_names.len() || missing_required {
                json!({ "trim": false, "keepIndices": [], "dropped": [] })
            } else {
                json!({ "trim": true, "keepIndices": keep, "dropped": dropped })
            }
        }
        Request::ValidateChain {
            name,
            collides_model,
            collides_chain,
            steps,
            known_mask,
            description,
            enabled_valid,
        } => {
            let err = |code: &str, step: Option<&str>| json!({ "ok": false, "code": code, "step": step, "name": Value::Null, "steps": [], "description": Value::Null });
            if !CHAIN_NAME.is_match(&name) {
                err("invalid_name", None)
            } else if name == "auto" {
                err("reserved_auto", None)
            } else if collides_model {
                err("collides_model", None)
            } else if collides_chain {
                err("collides_chain", None)
            } else if steps.is_empty() {
                err("empty_steps", None)
            } else if steps.len() > MAX_STEPS {
                err("too_many_steps", None)
            } else if known_mask.len() != steps.len() {
                err("unknown_step", steps.first().map(String::as_str))
            } else {
                let mut seen = HashSet::new();
                let mut clean_steps = Vec::with_capacity(steps.len());
                let mut failure: Option<Value> = None;
                for (step, known) in steps.iter().zip(known_mask.iter()) {
                    if !AUTO_STEPS.contains(&step.as_str()) && !*known {
                        failure = Some(err("unknown_step", Some(step.as_str())));
                        break;
                    }
                    if !seen.insert(step.as_str()) {
                        failure = Some(err("duplicate_step", Some(step.as_str())));
                        break;
                    }
                    clean_steps.push(step.clone());
                }
                if let Some(f) = failure {
                    f
                } else if !enabled_valid {
                    err("invalid_enabled", None)
                } else {
                    let desc: String = description.chars().take(200).collect();
                    json!({
                        "ok": true,
                        "code": Value::Null,
                        "step": Value::Null,
                        "name": name,
                        "steps": clean_steps,
                        "description": if desc.is_empty() { Value::Null } else { json!(desc) },
                    })
                }
            }
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_edge_policy_v1(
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
    fn handles_exhaustion_trim_and_chain_validation() {
        assert_eq!(
            eval(
                json!({"op":"exhaustion","status":429,"seconds":999999,"text":"FreeUsageLimitError","now":1000})
            )["seconds"],
            DAY_SEC
        );
        assert_eq!(
            eval(
                json!({"op":"exhaustion","status":503,"seconds":60,"text":"FreeUsageLimitError","now":1000})
            )["exhausted"],
            false
        );
        let trim = eval(json!({"op":"tool_trim","toolNames":["bash","custom_x"],"required":[]}));
        assert_eq!(trim["trim"], true);
        assert_eq!(trim["keepIndices"], json!([0]));
        assert_eq!(trim["dropped"], json!(["custom_x"]));

        let blocked = eval(
            json!({"op":"tool_trim","toolNames":["bash","custom_x"],"required":["missing_tool"]}),
        );
        assert_eq!(blocked["trim"], false);

        assert_eq!(
            eval(
                json!({"op":"validate_chain","name":"auto","collidesModel":false,"collidesChain":false,"steps":["auto"],"knownMask":[true],"description":"","enabledValid":true})
            )["code"],
            "reserved_auto"
        );
        assert_eq!(
            eval(
                json!({"op":"validate_chain","name":"my-chain","collidesModel":false,"collidesChain":false,"steps":["auto","auto"],"knownMask":[true,true],"description":"","enabledValid":true})
            )["code"],
            "duplicate_step"
        );
    }
}
