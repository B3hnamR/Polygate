use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^data:(image/[A-Za-z0-9_.+-]+);base64,([^\r\n\u{2028}\u{2029}]+)$").unwrap()
});

fn text(s: &str) -> Value {
    json!({"type":"text","text":s})
}

fn block(v: &Value) -> Result<Value, &'static str> {
    if let Some(s) = v.as_str() {
        return Ok(text(s));
    }
    match v["type"].as_str() {
        Some("text" | "input_text") => {
            let value = &v["text"];
            Ok(if value.is_null() {
                text("")
            } else if let Some(s) = value.as_str() {
                text(s)
            } else {
                text(&value.to_string())
            })
        }
        Some("image_url") => {
            let url = v["image_url"]["url"]
                .as_str()
                .or_else(|| v["image_url"].as_str())
                .ok_or("block")?;
            if let Some(parts) = IMAGE.captures(url) {
                return Ok(
                    json!({"type":"image","source":{"type":"base64","media_type":&parts[1],"data":&parts[2]}}),
                );
            }
            if url.starts_with("https://") || url.starts_with("http://") {
                return Ok(json!({"type":"image","source":{"type":"url","url":url}}));
            }
            Err("block")
        }
        _ => Err("block"),
    }
}

fn content(value: &Value) -> Result<Vec<Value>, &'static str> {
    match value {
        Value::String(s) if !s.is_empty() => Ok(vec![text(s)]),
        Value::Array(values) => values.iter().map(block).collect(),
        _ => Ok(vec![]),
    }
}

fn optional(dst: &mut Value, key: &str, src: &Value, field: &str) {
    if let Some(value) = src.get(field) {
        dst[key] = value.clone();
    }
}

fn tool(call: &Value) -> Result<Value, &'static str> {
    let f = &call["function"];
    let mut input = match &f["arguments"] {
        Value::Null => json!({}),
        Value::String(s) if s.is_empty() => json!({}),
        Value::String(s) => serde_json::from_str(s).map_err(|_| "arguments")?,
        v => v.clone(),
    };
    if !input.is_object() {
        input = json!({"value":input});
    }
    let mut result = json!({"type":"tool_use","input":input});
    optional(&mut result, "id", call, "id");
    optional(&mut result, "name", f, "name");
    Ok(result)
}

pub(super) fn turns(chat: &Value) -> Result<(Vec<Value>, Vec<Value>), &'static str> {
    let mut messages: Vec<Value> = Vec::new();
    let mut system = Vec::new();
    for m in chat["messages"].as_array().ok_or("messages")? {
        let mut parts = content(&m["content"])?;
        if matches!(m["role"].as_str(), Some("system" | "developer")) {
            system.append(&mut parts);
            continue;
        }
        let role = if m["role"] == "assistant" {
            "assistant"
        } else {
            "user"
        };
        if m["role"] == "tool" {
            if parts.is_empty() {
                parts.push(text(""));
            }
            let mut result = json!({"type":"tool_result","content":parts});
            optional(&mut result, "tool_use_id", m, "tool_call_id");
            parts = vec![result];
        }
        if let Some(calls) = m["tool_calls"].as_array() {
            for call in calls {
                parts.push(tool(call)?);
            }
        } else if !m["tool_calls"].is_null() {
            return Err("arguments");
        }
        if parts.is_empty() {
            parts.push(text(""));
        }
        if let Some(last) = messages.last_mut().filter(|v| v["role"] == role) {
            last["content"]
                .as_array_mut()
                .ok_or("messages")?
                .append(&mut parts);
        } else {
            messages.push(json!({"role":role,"content":parts}));
        }
    }
    Ok((messages, system))
}
