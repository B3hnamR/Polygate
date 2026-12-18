use super::common::*;
use serde_json::{Value, json};

fn message(body: &str) -> Value {
    json!({"type":"message","role":"assistant",
        "content":[{"type":"output_text","text":body,"annotations":[]}]})
}

pub(super) fn response(chat: &Value, model: &str) -> Value {
    let choice = &chat["choices"][0];
    let msg = &choice["message"];
    let reason = match choice["finish_reason"].as_str() {
        Some("length") => Some("max_output_tokens"),
        Some("content_filter") => Some("content_filter"),
        _ => None,
    };
    let mut output = Vec::new();
    if let Some(thought) = thinking(msg) {
        output.push(json!({"type":"reasoning","summary":[{"text":thought}]}));
    }
    let body = text(&msg["content"]);
    if !body.is_empty() {
        output.push(message(&body));
    }
    if let Some(calls) = msg["tool_calls"].as_array() {
        for (i, call) in calls.iter().enumerate() {
            let args = match &call["function"]["arguments"] {
                Value::String(s) => s.clone(),
                Value::Null => "{}".to_owned(),
                v => v.to_string(),
            };
            let cid = call["id"].as_str();
            output.push(json!({"type":"function_call",
                "id":cid.map(str::to_owned).unwrap_or_else(||id("fc_",16)),
                "call_id":cid.map(str::to_owned).unwrap_or_else(||format!("call_{i}")),
                "name":name(call),"arguments":args}));
        }
    }
    if output.is_empty() {
        output.push(message(""));
    }
    let rid = chat["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| format!("resp_{}", s.strip_prefix("resp_").unwrap_or(s)))
        .unwrap_or_else(|| id("resp_", 24));
    let mut result = json!({"id":rid,"object":"response",
        "created_at":chat["created"].as_u64().unwrap_or_else(now),
        "status":if reason.is_some(){"incomplete"}else{"completed"},
        "model":model,"output":output,"usage":usage(chat,true)});
    if let Some(reason) = reason {
        result["incomplete_details"] = json!({"reason":reason});
    }
    result
}
