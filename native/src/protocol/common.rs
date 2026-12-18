use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) fn id(prefix: &str, digits: usize) -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}{}", &hex[..digits])
}

pub(super) fn text(content: &Value) -> String {
    match content {
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| {
                p.as_str()
                    .or_else(|| p["text"].as_str())
                    .or_else(|| p["content"].as_str())
                    .or_else(|| p["input_text"].as_str())
            })
            .collect(),
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => content.to_string(),
    }
}

pub(super) fn thinking(msg: &Value) -> Option<&str> {
    [&msg["reasoning_content"], &msg["reasoning"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty())
}

pub(super) fn name(call: &Value) -> &str {
    call["function"]["name"]
        .as_str()
        .or_else(|| call["name"].as_str())
        .unwrap_or("unknown")
}

pub(super) fn usage(chat: &Value, total: bool) -> Value {
    let u = &chat["usage"];
    let input = u["prompt_tokens"].as_u64().unwrap_or_default();
    let output = u["completion_tokens"].as_u64().unwrap_or_default();
    let mut usage = json!({"input_tokens":input,"output_tokens":output});
    if total {
        usage["total_tokens"] = json!(
            u["total_tokens"]
                .as_u64()
                .unwrap_or(input.saturating_add(output))
        );
    }
    usage
}
