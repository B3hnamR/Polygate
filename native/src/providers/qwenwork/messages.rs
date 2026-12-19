use super::{blocks, truthy};
use serde_json::{Value, json};

fn tools(chat: &Value, out: &mut Value) -> Result<(), &'static str> {
    let Some(tools) = chat["tools"].as_array().filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let mut converted = Vec::new();
    for def in tools {
        let f = def.get("function").ok_or("tool")?;
        let mut item = json!({"input_schema":{"type":"object","properties":{}}});
        for key in ["name", "description"] {
            if let Some(v) = f.get(key) {
                item[key] = v.clone();
            }
        }
        if truthy(&f["parameters"]) {
            item["input_schema"] = f["parameters"].clone();
        }
        converted.push(item);
    }
    out["tools"] = Value::Array(converted);
    let choice = &chat["tool_choice"];
    if truthy(choice) {
        out["tool_choice"] = if truthy(&choice["function"]) {
            let mut result = json!({"type":"tool"});
            if let Some(name) = choice["function"].get("name") {
                result["name"] = name.clone();
            }
            result
        } else if choice == "required" {
            json!({"type":"any"})
        } else {
            json!({"type":choice})
        };
    }
    Ok(())
}

pub(super) fn convert(model: &str, chat: &Value) -> Result<Value, &'static str> {
    let (messages, system) = blocks::turns(chat)?;
    let limit = [&chat["max_tokens"], &chat["max_completion_tokens"]]
        .into_iter()
        .find(|v| !v.is_null())
        .cloned()
        .unwrap_or(json!(16384));
    let mut out = json!({"model":model,"messages":messages,"stream":true,"max_tokens":limit});
    if !system.is_empty() {
        out["system"] = Value::Array(system);
    }
    let stop = &chat["stop"];
    if truthy(stop) {
        out["stop_sequences"] = if stop.is_array() {
            stop.clone()
        } else {
            json!([stop])
        };
    }
    if truthy(&chat["response_format"]) && chat["response_format"]["type"] != "text" {
        return Err("format");
    }
    for key in ["temperature", "top_p", "thinking"] {
        if !chat[key].is_null() {
            out[key] = chat[key].clone();
        }
    }
    let effort = &chat["reasoning_effort"];
    if model == "qwen4-max" && matches!(effort.as_str(), Some("low" | "medium" | "high")) {
        out["output_config"] = json!({"effort":effort});
    }
    tools(chat, &mut out)?;
    Ok(out)
}
