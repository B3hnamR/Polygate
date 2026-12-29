use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};
const MAX_STEPS: usize = 8;
static CHAIN_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,39}$").expect("valid regex"));

const AUTO_STEPS: &[&str] = &["auto", "auto:smart", "auto:fast"];

pub(super) fn validate(
    name: String,
    collides_model: bool,
    collides_chain: bool,
    steps: Vec<String>,
    known_mask: Vec<bool>,
    description: String,
    enabled_valid: bool,
) -> Value {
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
