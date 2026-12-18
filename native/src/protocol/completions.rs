use super::common::now;
use serde_json::{Value, json};

pub(super) fn completion(chat: &Value, model: &str, stream: bool) -> Option<Value> {
    let choice = &chat["choices"][0];
    let usage = &chat["usage"];
    if stream && choice.is_null() && usage.is_null() {
        return None;
    }
    let id = chat["id"].as_str().unwrap_or_default();
    let id = if !stream && id.is_empty() {
        format!("cmpl-{}", uuid::Uuid::new_v4())
    } else {
        id.strip_prefix("chatcmpl-")
            .map(|s| format!("cmpl-{s}"))
            .unwrap_or_else(|| id.to_owned())
    };
    let mut result = json!({"id":id,"object":"text_completion","model":model,"choices":[]});
    if stream {
        if let Some(time) = chat.get("created") {
            result["created"] = time.clone();
        }
    } else {
        result["created"] = json!(
            chat["created"]
                .as_u64()
                .filter(|n| *n != 0)
                .unwrap_or_else(now)
        );
    }
    if !stream || !choice.is_null() {
        let content = &choice["message"]["content"];
        let text = if !stream && !content.is_null() {
            content.clone()
        } else if choice["delta"]["content"].is_null() {
            json!("")
        } else {
            choice["delta"]["content"].clone()
        };
        let finish = choice["finish_reason"]
            .as_str()
            .or(if stream { None } else { Some("stop") });
        result["choices"] = json!([{"text":text,"index":0,"logprobs":null,"finish_reason":finish}]);
    }
    if !usage.is_null() && (!stream || choice.is_null()) {
        result["usage"] = usage.clone();
    }
    Some(result)
}
