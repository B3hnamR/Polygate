//! Map caller effort and history preferences, applying GLM-5.4 limits only when enabled.
use super::truthy;
use serde_json::{Value, json};

fn requested(source: &Value) -> String {
    let raw = [
        &source["output_config"]["effort"],
        &source["reasoning_effort"],
        &source["reasoningEffort"],
        &source["reasoning"]["effort"],
    ]
    .into_iter()
    .find(|v| !v.is_null());
    raw.map_or_else(
        || "high".into(),
        |v| super::messages::string(Some(v)).to_lowercase(),
    )
}

fn effort(raw: &str) -> Result<&'static str, String> {
    match raw {
        "none" | "off" | "disabled" | "minimal" | "low" => Ok("low"),
        "medium" | "high" => Ok("high"),
        "xhigh" | "extra" | "max" => Ok("max"),
        _ => Err("Reasoning effort must be low, medium, high, max, or none.".into()),
    }
}

fn object(value: &mut Value) -> &mut Value {
    if !value.is_object() {
        *value = json!({})
    }
    value
}

pub(super) fn initial(
    out: &mut Value,
    source: &Value,
    policy: &Value,
    native: bool,
) -> Result<(), String> {
    let raw = requested(source);
    let normalized =
        raw.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    let kind = &source["thinking"]["type"];
    let disabled = source["enable_thinking"] == false
        || source["reasoning"]["enabled"] == false
        || kind == false
        || kind == "off"
        || kind == "disabled"
        || matches!(normalized, "none" | "off" | "disabled");
    if policy["enabled"] != true {
        if disabled {
            return Err("ZCode GLM models always use reasoning. Use reasoning_effort low, high, or max; disabling reasoning is not supported.".into());
        }
        if !native || !truthy(&out["thinking"]) {
            out["thinking"] = json!({"type":"enabled"});
            out["output_config"] = json!({"effort":effort(&raw)?});
        }
        return Ok(());
    }
    let wanted = if disabled {
        "low"
    } else {
        match normalized {
            "light" => "low",
            "ultra" => "max",
            other => effort(other)?,
        }
    };
    let level = match policy["maxEffort"].as_str() {
        Some("low") => "low",
        Some("max") => wanted,
        _ if wanted == "max" => "high",
        _ => wanted,
    };
    object(&mut out["output_config"])["effort"] = json!(level);
    object(&mut out["thinking"])["type"] = json!("enabled");
    for key in [
        "enable_thinking",
        "reasoning",
        "reasoning_effort",
        "reasoningEffort",
    ] {
        out.as_object_mut()
            .expect("request object")
            .shift_remove(key);
    }
    Ok(())
}

pub(super) fn history(out: &mut Value, source: &Value, policy: &Value) -> Result<(), String> {
    if let Some(clear) = source["thinking"].get("clear_thinking") {
        if !clear.is_boolean() {
            return Err("thinking.clear_thinking must be a boolean.".into());
        }
        object(&mut out["thinking"])["clear_thinking"] = clear.clone();
    }
    if policy["enabled"] == true
        && let Some(mode @ ("clear" | "preserve")) = policy["thinkingHistory"].as_str()
    {
        out["thinking"]["clear_thinking"] = json!(mode == "clear");
    }
    Ok(())
}
