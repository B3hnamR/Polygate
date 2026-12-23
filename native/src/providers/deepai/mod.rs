//! Responses request conversion. No provider sessions, transport or credentials.
mod compact;
mod input;
mod pairs;
#[allow(unused_imports)]
pub(super) use compact::fit;
mod reply;
#[allow(unused_imports)]
pub(crate) use reply::ResponsesStream;

/// # Safety
/// Caller owns disjoint live input and writable output for the full call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_deepai_reply_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { super::transform(reply::convert, input, len, out, capacity) }
}
use super::truthy;
use serde_json::{Value, json};

fn tool(t: &Value) -> Value {
    let f = &t["function"];
    if t["type"] != "function" || !truthy(f) {
        return t.clone();
    }
    let mut out = json!({"type":"function"});
    if let Some(name) = f.get("name") {
        out["name"] = name.clone();
    }
    for key in ["description", "parameters"] {
        if truthy(&f[key]) {
            out[key] = f[key].clone();
        }
    }
    out
}

pub(crate) fn responses(model: &str, chat: &Value) -> Value {
    let (prompt, rows) = input::convert(chat);
    let mut out = json!({"model":model,"input":rows,"stream":true,"store":false});
    if !prompt.is_empty() {
        out["instructions"] = Value::String(prompt);
    }
    for key in ["temperature", "top_p"] {
        if chat[key].is_number() {
            out[key] = chat[key].clone();
        }
    }
    for key in ["max_output_tokens", "max_completion_tokens", "max_tokens"] {
        if chat[key].is_number() {
            out["max_output_tokens"] = chat[key].clone();
            break;
        }
    }
    if let Some(effort) = chat["reasoning_effort"].as_str().filter(|s| !s.is_empty()) {
        out["reasoning"] = json!({"effort":effort});
    }
    if chat["parallel_tool_calls"].is_boolean() {
        out["parallel_tool_calls"] = chat["parallel_tool_calls"].clone();
    }
    if let Some(tools) = chat["tools"].as_array().filter(|v| !v.is_empty()) {
        out["tools"] = Value::Array(tools.iter().map(tool).collect());
        if let Some(choice) = chat.get("tool_choice") {
            out["tool_choice"] =
                if choice["type"] == "function" && truthy(&choice["function"]["name"]) {
                    json!({"type":"function","name":choice["function"]["name"]})
                } else {
                    choice.clone()
                };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_interleaved_developer_messages_and_calls() {
        let chat = json!({"messages":[
            {"role":"system","content":"one"},{"role":"developer","content":[{"text":"two"}]},
            {"role":"assistant","tool_calls":[{"id":"abc","function":{"name":"f","arguments":{"ok":true}}}]},
            {"role":"tool","tool_call_id":"abc","content":"fine"},
            {"role":"system","content":"later"}
        ],"max_tokens":20,"max_output_tokens":30,"tools":[{"type":"function","function":{"name":"f"}}]});
        let out = responses("model", &chat);
        assert_eq!(out["instructions"], "one\n\ntwo");
        assert_eq!(out["input"][0]["arguments"], r#"{"ok":true}"#);
        assert_eq!(out["input"][1]["call_id"], "abc");
        assert_eq!(out["input"][2]["role"], "developer");
        assert_eq!(out["max_output_tokens"], 30);
        assert_eq!(out["tools"][0]["name"], "f");
    }
}
