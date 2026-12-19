//! OpenAI messages to Z.ai content blocks. Native Anthropic requests skip this step.
use super::truthy;
use serde_json::{Value, json};

pub(super) fn string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(_)) => "[object Object]".into(),
        Some(Value::Array(rows)) => rows
            .iter()
            .map(|r| {
                if r.is_null() {
                    String::new()
                } else {
                    string(Some(r))
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(v) => v.to_string(),
    }
}

fn block(part: &Value) -> Result<Value, String> {
    match part["type"].as_str() {
        Some("text" | "input_text") => {
            let text = if part["text"].is_null() {
                String::new()
            } else {
                string(part.get("text"))
            };
            Ok(json!({"type":"text","text":text}))
        }
        Some("image_url") => {
            let image = &part["image_url"];
            let url = image
                .as_str()
                .or_else(|| image["url"].as_str())
                .ok_or("image_url.url must be a string.")?;
            let Some(data) = url.strip_prefix("data:") else {
                return Ok(json!({"type":"image","source":{"type":"url","url":url}}));
            };
            let (header, data) = data
                .split_once(',')
                .filter(|(h, _)| h.contains(";base64"))
                .ok_or("Images must be base64 data URLs.")?;
            Ok(
                json!({"type":"image","source":{"type":"base64","media_type":header.split(';').next(),"data":data}}),
            )
        }
        Some("image" | "tool_use" | "tool_result" | "thinking" | "redacted_thinking") => {
            Ok(part.clone())
        }
        _ => Err(format!(
            "Unsupported content part: {}.",
            string(part.get("type"))
        )),
    }
}

fn parts(content: &Value) -> Result<Vec<Value>, String> {
    match content {
        Value::Null => Ok(vec![]),
        Value::String(s) if s.is_empty() => Ok(vec![]),
        Value::String(s) => Ok(vec![json!({"type":"text","text":s})]),
        Value::Array(rows) => rows.iter().map(block).collect(),
        _ => Err("Message content must be text or a list of parts.".into()),
    }
}

fn tool(call: &Value) -> Result<Value, String> {
    let f = &call["function"];
    let args = &f["arguments"];
    let input = if !truthy(args) {
        json!({})
    } else if let Some(text) = args.as_str() {
        serde_json::from_str(text).map_err(|_| "Tool call arguments must be valid JSON.")?
    } else {
        args.clone()
    };
    let mut out = json!({"type":"tool_use","input":input});
    if let Some(id) = call.get("id") {
        out["id"] = id.clone()
    }
    if let Some(name) = f.get("name") {
        out["name"] = name.clone()
    }
    Ok(out)
}

pub(super) fn convert(messages: &[Value]) -> Result<Vec<Value>, String> {
    let mut result: Vec<Value> = Vec::new();
    for row in messages {
        let mut content = parts(&row["content"])?;
        let role = match row["role"].as_str() {
            Some("system" | "developer") => {
                if content.iter().any(|b| b["type"] != "text") {
                    return Err("System messages must be text.".into());
                }
                if !content.is_empty() {
                    result.push(json!({"role":"system","content":content}))
                }
                continue;
            }
            Some("tool") => {
                let mut part = json!({"type":"tool_result","content":content});
                if let Some(id) = row.get("tool_call_id") {
                    part["tool_use_id"] = id.clone()
                }
                content = vec![part];
                "user"
            }
            Some("assistant") => {
                if let Some(calls) = row["tool_calls"].as_array() {
                    for call in calls {
                        content.push(tool(call)?)
                    }
                } else if truthy(&row["tool_calls"]) {
                    return Err("Tool calls must be a list.".into());
                }
                "assistant"
            }
            Some("user") => "user",
            _ => {
                return Err(format!(
                    "Unsupported message role: {}.",
                    string(row.get("role"))
                ));
            }
        };
        if content.is_empty() {
            continue;
        }
        if let Some(last) = result.last_mut().filter(|last| last["role"] == role) {
            last["content"]
                .as_array_mut()
                .expect("content blocks")
                .extend(content);
        } else {
            result.push(json!({"role":role,"content":content}))
        }
    }
    if result.iter().all(|row| row["role"] == "system") {
        return Err("At least one user or assistant message is required.".into());
    }
    Ok(result)
}

pub(super) fn prepare(chat: &Value) -> Value {
    let rows = chat["messages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match convert(rows) {
        Ok(messages) => json!({"messages":messages}),
        Err(error) => json!({"invalid":error}),
    }
}
