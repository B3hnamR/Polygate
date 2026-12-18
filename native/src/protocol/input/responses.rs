use super::{EMPTY, Issue, Result, blank, parts::parts, shared::*};
use serde_json::{Value, json};

fn flush_calls(out: &mut Vec<Value>, calls: &mut Vec<Value>) {
    if calls.is_empty() {
        return;
    }
    let mut assistant = json!({"role":"assistant","content":""});
    assistant["tool_calls"] = Value::Array(std::mem::take(calls));
    out.push(assistant);
}

fn messages(body: &Value) -> Result<Vec<Value>> {
    let mut out = vec![];
    if let Some(system) = nonempty(&body["instructions"]) {
        out.push(json!({"role":"system","content":system}));
    }
    let items = match &body["input"] {
        Value::String(s) if !blank(s) => {
            out.push(json!({"role":"user","content":s}));
            return Ok(out);
        }
        Value::Array(a) if !a.is_empty() => a,
        Value::String(_) | Value::Array(_) | Value::Null => return Err(EMPTY.into()),
        _ => return Err(Issue::Compatibility),
    };
    let mut calls = vec![];
    for item in items {
        let id = first(&item["call_id"], &item["id"]);
        let kind = item["type"].as_str();
        if kind == Some("function_call") {
            calls.push(call(id, &item["name"], &item["arguments"]));
            continue;
        }
        let message = kind == Some("message")
            || (kind.is_none() && (!item["role"].is_null() || !item["content"].is_null()));
        if !message && kind != Some("function_call_output") {
            continue;
        }
        flush_calls(&mut out, &mut calls);
        if message {
            let role = item["role"].as_str().unwrap_or("user");
            match &item["content"] {
                Value::String(s) if !s.is_empty() => out.push(json!({"role":role,"content":s})),
                Value::Array(a) => {
                    let (content, _) = parts(a, false)?;
                    if !content.is_empty() {
                        let mut entry = json!({"role":role});
                        entry["content"] = Value::Array(content);
                        out.push(entry);
                    }
                }
                _ => {}
            }
        } else {
            let (pictures, content) = match &item["output"] {
                Value::Array(a) => {
                    let (pics, text) = parts(a, true)?;
                    (
                        pics,
                        if text.is_empty() {
                            json!(" ")
                        } else {
                            json!(text)
                        },
                    )
                }
                Value::Null => (vec![], json!(" ")),
                v => (vec![], v.clone()),
            };
            out.push(json!({"role":"tool","tool_call_id":id.as_str().unwrap_or("call_0"),"content":content}));
            if !pictures.is_empty() {
                out.push(json!({"role":"user","content":pictures}));
            }
        }
    }
    flush_calls(&mut out, &mut calls);
    Ok(out)
}

pub(super) fn convert(body: &Value) -> Result<Value> {
    match &body["previous_response_id"] {
        Value::Null | Value::Bool(false) => {}
        Value::String(s) if s.is_empty() => {}
        Value::Number(n) if n.as_f64() == Some(0.) => {}
        _ => return Err(Issue::Unsupported),
    }
    let mut chat = base(body, messages(body)?, true)?;
    copy(body, &mut chat, &["parallel_tool_calls"]);
    let fmt = &body["text"]["format"];
    match fmt["type"].as_str() {
        Some("json_schema") => {
            if fmt["name"].as_str().is_none_or(blank)
                || !(fmt["schema"].is_object() || fmt["schema"].is_array())
            {
                return Err("text.format json_schema requires name and schema.".into());
            }
            let mut schema = json!({});
            copy(
                fmt,
                &mut schema,
                &["name", "description", "schema", "strict"],
            );
            chat["response_format"] = json!({"type":"json_schema","json_schema":schema});
        }
        Some("json_object") => chat["response_format"] = json!({"type":"json_object"}),
        Some("text") => {}
        Some(kind) => {
            return Err(Issue::Invalid(format!(
                "Unsupported text.format type: {kind}"
            )));
        }
        None if !fmt.is_null() => return Err(Issue::Compatibility),
        _ => {}
    }
    let choice = &body["tool_choice"];
    if choice.is_string() {
        chat["tool_choice"] = choice.clone();
    } else if choice["type"] == "function" || nonempty(&choice["name"]).is_some() {
        let name = first(&choice["function"]["name"], &choice["name"]);
        if name.is_null() {
            return Err(Issue::Compatibility);
        }
        chat["tool_choice"] = json!({"type":"function","function":{"name":name}});
    }
    Ok(chat)
}
