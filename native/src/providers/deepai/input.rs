use super::truthy;
use serde_json::{Value, json};

fn system(role: &str) -> bool {
    matches!(role, "system" | "developer")
}

fn instructions(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["text"].as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parts(content: &Value, role: &str) -> Vec<Value> {
    let kind = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    if let Some(text) = content.as_str() {
        return vec![json!({"type":kind,"text":text})];
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            let image = &part["image_url"];
            match part["type"].as_str()? {
                "text" | "input_text" | "output_text" if part["text"].is_string() => {
                    Some(json!({"type":kind,"text":part["text"]}))
                }
                "image_url" | "input_image" => {
                    let url = if part["type"] == "image_url" && !image.is_string() {
                        &image["url"]
                    } else {
                        image
                    };
                    truthy(url).then(|| json!({"type":"input_image","image_url":url}))
                }
                _ => None,
            }
        })
        .collect()
}

fn call(tc: &Value) -> Value {
    let f = &tc["function"];
    let name = if truthy(&f["name"]) {
        &f["name"]
    } else {
        &tc["name"]
    };
    let id = if truthy(&tc["id"]) {
        &tc["id"]
    } else {
        &tc["call_id"]
    };
    let id = if truthy(id) {
        id.clone()
    } else {
        json!(format!(
            "call_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ))
    };
    let arguments = match &f["arguments"] {
        Value::String(s) => s.clone(),
        Value::Null => "{}".to_owned(),
        v => v.to_string(),
    };
    json!({"type":"function_call","call_id":id,"name":name.as_str().unwrap_or_default(),"arguments":arguments})
}

pub(super) fn convert(chat: &Value) -> (String, Vec<Value>) {
    let mut leading = true;
    let mut prompt = Vec::new();
    let mut input = Vec::new();
    for m in chat["messages"].as_array().into_iter().flatten() {
        let role = m["role"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        let body = &m["content"];
        if leading && system(role) {
            let text = instructions(body);
            if !text.trim().is_empty() {
                prompt.push(text);
            }
            continue;
        }
        leading = false;
        if !m.is_object() {
            continue;
        }
        if role == "tool" {
            let id = if truthy(&m["tool_call_id"]) {
                &m["tool_call_id"]
            } else {
                &m["id"]
            };
            let output = match body {
                Value::String(s) => s.clone(),
                Value::Null => "\"\"".to_owned(),
                v => v.to_string(),
            };
            input.push(json!({"type":"function_call_output","call_id":id.as_str().unwrap_or_default(),"output":output}));
            continue;
        }
        let content = parts(body, role);
        if role == "assistant"
            && let Some(calls) = m["tool_calls"].as_array().filter(|a| !a.is_empty())
        {
            if !content.is_empty() {
                input.push(json!({"type":"message","role":role,"content":content}));
            }
            input.extend(calls.iter().map(call));
            continue;
        }
        let role = if system(role) { "developer" } else { role };
        input.push(json!({"type":"message","role":role,"content":content}));
    }
    (prompt.join("\n\n"), input)
}
