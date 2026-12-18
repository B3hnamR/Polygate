use super::{EMPTY, Issue, Result, shared::*};
use crate::protocol::common::text;
use serde_json::{Value, json};

fn image(block: &Value) -> Option<Value> {
    if block["type"] != "image" {
        return None;
    }
    let src = &block["source"];
    let url = match src["type"].as_str()? {
        "url" => nonempty(&src["url"])?.to_owned(),
        "base64" => format!(
            "data:{};base64,{}",
            src["media_type"].as_str().unwrap_or("image/png"),
            src["data"].as_str()?
        ),
        _ => return None,
    };
    Some(json!({"type":"image_url","image_url":{"url":url}}))
}

#[derive(Default)]
struct Parts {
    text: String,
    images: Vec<Value>,
}

impl Parts {
    fn flush(&mut self, out: &mut Vec<Value>, role: &str, calls: Vec<Value>) {
        let body = std::mem::take(self);
        if body.text.is_empty() && body.images.is_empty() && calls.is_empty() {
            return;
        }
        let content = if body.images.is_empty() {
            Value::String(body.text)
        } else {
            let mut parts = vec![];
            if !body.text.is_empty() {
                parts.push(json!({"type":"text","text":body.text}));
            }
            parts.extend(body.images);
            Value::Array(parts)
        };
        let mut item = json!({"role":role});
        item["content"] = content;
        if !calls.is_empty() {
            item["tool_calls"] = Value::Array(calls);
        }
        out.push(item);
    }
}

fn message(m: &Value, out: &mut Vec<Value>) {
    let role = if m["role"] == "assistant" {
        "assistant"
    } else {
        "user"
    };
    if let Some(content) = m["content"].as_str() {
        out.push(json!({"role":role,"content":content}));
        return;
    }
    let mut parts = Parts::default();
    let mut calls = vec![];
    for b in array(&m["content"]) {
        match b["type"].as_str() {
            Some("text") => parts.text.push_str(b["text"].as_str().unwrap_or_default()),
            Some("image") => parts.images.extend(image(b)),
            Some("tool_use") => calls.push(call(&b["id"], &b["name"], &b["input"])),
            Some("tool_result") => {
                parts.flush(out, role, vec![]);
                let id = first(&b["tool_use_id"], &b["id"])
                    .as_str()
                    .unwrap_or("call_0");
                let mut content = text(&b["content"]);
                if content.is_empty() && !b["content"].is_string() {
                    content.push(' ');
                }
                out.push(json!({"role":"tool","tool_call_id":id,"content":content}));
                let pictures: Vec<_> = array(&b["content"]).iter().filter_map(image).collect();
                if !pictures.is_empty() {
                    out.push(json!({"role":"user","content":pictures}));
                }
            }
            _ => {}
        }
    }
    if role == "user" {
        parts.flush(out, role, vec![]);
    }
    parts.flush(out, "assistant", calls);
}

pub(super) fn convert(body: &Value) -> Result<Value> {
    if array(&body["messages"]).is_empty() {
        return Err(EMPTY.into());
    }
    let mut messages = vec![];
    let system = match &body["system"] {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| nonempty(p).or_else(|| nonempty(&p["text"])))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => return Err(Issue::Compatibility),
    };
    if !system.is_empty() {
        messages.push(json!({"role":"system","content":system}));
    }
    for m in array(&body["messages"]) {
        message(m, &mut messages);
    }
    let mut chat = base(body, messages, false)?;
    let stops = array(&body["stop_sequences"]);
    if !stops.is_empty() {
        chat["stop"] = json!(&stops[..stops.len().min(4)]);
    }
    let choice = &body["tool_choice"];
    match choice["type"].as_str() {
        Some("tool") => {
            let name = nonempty(&choice["name"])
                .ok_or("tool_choice.name is required when tool_choice.type is 'tool'")?;
            chat["tool_choice"] = json!({"type":"function","function":{"name":name}});
        }
        Some("any") => chat["tool_choice"] = json!("required"),
        Some("auto" | "none") => chat["tool_choice"] = choice["type"].clone(),
        _ if choice.is_string() => chat["tool_choice"] = choice.clone(),
        _ => {}
    }
    if choice["disable_parallel_tool_use"] == true {
        chat["parallel_tool_calls"] = json!(false);
    }
    Ok(chat)
}
