//! One complete web SSE block. State belongs to the individual request.
use super::trim;
use serde_json::{Value, json};
use std::fmt::Write;

fn frame(out: &mut String, delta: Value, reason: Option<&str>) {
    let chunk = json!({"object":"chat.completion.chunk","choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
    let _ = write!(out, "data: {chunk}\n\n");
}

pub(super) fn encode(block: &str, mut ids: Vec<String>) -> Value {
    let mut thread = None;
    let mut done = false;
    let mut reasoning = Vec::new();
    let mut text = Vec::new();
    let mut tools = Vec::new();
    for line in block.lines() {
        let Some(data) = trim(line).strip_prefix("data:") else {
            continue;
        };
        let Ok(ev) = serde_json::from_str::<Value>(trim(data)) else {
            continue;
        };
        if !ev["error"].is_null() {
            let error = ev["error"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| ev["error"].to_string());
            let chunk = json!({"error":{"message":error,"type":"upstream_error"}});
            return json!({"ids":ids,"thread":thread,"error":error,"done":true,"output":format!("data: {chunk}\n\n")});
        }
        match ev["type"].as_str() {
            Some("delta" | "agent_delta") if ev["text"].is_string() => {
                text.push(json!({"content":ev["text"]}))
            }
            Some("reasoning_delta") if ev["text"].is_string() => {
                reasoning.push(json!({"reasoning_content":ev["text"]}))
            }
            Some("agent_tool") => {
                let Some(name) = ev["toolName"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let key = ev["toolCallId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("anon_{}", ids.len()));
                let index = ids.iter().position(|id| id == &key).unwrap_or_else(|| {
                    ids.push(key.clone());
                    ids.len() - 1
                });
                tools.push(json!({"tool_calls":[{"index":index,"id":format!("call_{key}"),"type":"function",
                    "function":{"name":name,"arguments":"{}"}}]}));
            }
            Some("meta" | "title") => {
                let id = ev
                    .get("threadId")
                    .filter(|v| !v.is_null())
                    .unwrap_or(&ev["thread_id"]);
                if let Some(value) = id.as_str().filter(|s| !s.is_empty()) {
                    thread = Some(value.to_owned())
                }
            }
            Some("done") => done = true,
            _ => {}
        }
    }
    let mut output = String::new();
    for delta in reasoning.into_iter().chain(text).chain(tools) {
        frame(&mut output, delta, None)
    }
    if done {
        frame(
            &mut output,
            json!({}),
            Some(if ids.is_empty() { "stop" } else { "tool_calls" }),
        );
        output.push_str("data: [DONE]\n\n");
    }
    json!({"ids":ids,"thread":thread,"error":null,"done":done,"output":output})
}
