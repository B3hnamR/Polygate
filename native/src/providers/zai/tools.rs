use super::truthy;
use serde_json::{Value, json};

fn definition(tool: &Value) -> Result<Value, String> {
    if tool["type"] != "function" {
        return Err("Only function tools are supported.".into());
    }
    let f = &tool["function"];
    let mut entry = json!({"description":"","input_schema":{"type":"object"}});
    if let Some(name) = f.get("name") {
        entry["name"] = name.clone()
    }
    if truthy(&f["description"]) {
        entry["description"] = f["description"].clone()
    }
    if truthy(&f["parameters"]) {
        entry["input_schema"] = f["parameters"].clone()
    }
    Ok(entry)
}

pub(super) fn apply(out: &mut Value, source: &Value, native: bool) -> Result<(), String> {
    let choice = &source["tool_choice"];
    if choice == "none" || choice["type"] == "none" {
        if out["messages"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|b| matches!(b["type"].as_str(), Some("tool_use" | "tool_result")))
                })
            })
        }) {
            return Err("tool_choice \"none\" with earlier tool calls is not supported by Z.ai's coding plan.".into());
        }
        let fields = out.as_object_mut().expect("request object");
        fields.shift_remove("tools");
        fields.shift_remove("tool_choice");
        return Ok(());
    }
    if !native && let Some(tools) = source["tools"].as_array().filter(|v| !v.is_empty()) {
        out["tools"] = Value::Array(tools.iter().map(definition).collect::<Result<_, _>>()?);
        if let Some(name) = choice.as_str() {
            out["tool_choice"] = json!({"type":if name=="required"{"any"}else{name}});
        } else if truthy(&choice["function"]["name"]) {
            out["tool_choice"] = json!({"type":"tool","name":choice["function"]["name"]});
        }
    }
    if out["tools"].as_array().is_some_and(|t| !t.is_empty()) {
        if out["tool_choice"].is_null() {
            out["tool_choice"] = json!({"type":"auto"})
        }
        if !native && source["parallel_tool_calls"] == false {
            out["tool_choice"]["disable_parallel_tool_use"] = json!(true)
        }
    }
    Ok(())
}
