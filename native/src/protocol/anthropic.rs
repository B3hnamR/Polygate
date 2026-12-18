use super::common::*;
use serde_json::{Value, json};

fn input(call: &Value) -> Value {
    let args = &call["function"]["arguments"];
    let args = if args.is_null() {
        &call["arguments"]
    } else {
        args
    };
    match args {
        Value::Null => json!({}),
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
            .unwrap_or_else(|| json!({})),
        _ => args.clone(),
    }
}

pub(super) fn message(chat: &Value, model: &str) -> Value {
    let choice = &chat["choices"][0];
    let msg = &choice["message"];
    let mut blocks = Vec::new();
    if let Some(reason) = thinking(msg) {
        blocks.push(json!({"type":"thinking","thinking":reason,"signature":""}));
    }
    let body = text(&msg["content"]);
    if !body.is_empty() {
        blocks.push(json!({"type":"text","text":body}));
    }
    let calls = msg["tool_calls"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for call in calls {
        let tool = call["id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| id("toolu_", 16));
        blocks.push(json!({"type":"tool_use","id":tool,"name":name(call),"input":input(call)}));
    }
    if blocks.is_empty() {
        blocks.push(json!({"type":"text","text":""}));
    }
    let stop = match choice["finish_reason"].as_str() {
        Some("length") => "max_tokens",
        Some("tool_calls" | "function_call") if !calls.is_empty() => "tool_use",
        _ => "end_turn",
    };
    let mid = chat["id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| id("msg_", 24));
    json!({"id":mid,"type":"message","role":"assistant","model":model,
        "content":blocks,"stop_reason":stop,"stop_sequence":null,"usage":usage(chat,false)})
}
