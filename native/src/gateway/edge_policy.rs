//! Gateway exhaustion, OpenCode tool trimming, and chain validation policies.
//! Receives only numeric codes, tool names, and chain metadata; no keys or prompts.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

pub(super) const DAY_SEC: i64 = 86_400;
#[path="chain_validation.rs"]
mod chain_validation;

static FREE_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)FreeUsageLimit|Free usage limit").expect("valid regex"));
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
            chain_validation::validate(name,collides_model,collides_chain,steps,known_mask,description,enabled_valid)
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
