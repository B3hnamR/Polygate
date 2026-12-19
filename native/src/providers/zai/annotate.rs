use super::truthy;
use serde_json::{Value, json};

fn marker(block: &Value) -> String {
    let source = &block["source"];
    if source["type"] == "url"
        && let Some(url) = source["url"].as_str().filter(|s| !s.is_empty())
    {
        return format!("[Image: source: {url}]");
    }
    let media = source["media_type"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("image/png");
    let extension = media.rsplit('/').next().unwrap_or("png");
    format!("[Image: source: image.{extension}]")
}

fn images(parts: &mut Vec<Value>) {
    let mut iter = std::mem::take(parts).into_iter().peekable();
    while let Some(block) = iter.next() {
        let add = block["type"] == "image"
            && !iter.peek().is_some_and(|next| {
                next["type"] == "text"
                    && next["text"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("[Image: source:"))
            });
        let label = add.then(|| marker(&block));
        parts.push(block);
        if let Some(text) = label {
            parts.push(json!({"type":"text","text":text}))
        }
    }
}

pub(super) fn prepare(mut chat: Value) -> Result<Value, &'static str> {
    let cache = chat["cache"] == true;
    apply(&mut chat, cache)?;
    Ok(chat)
}

pub(super) fn apply(chat: &mut Value, cache: bool) -> Result<(), &'static str> {
    let rows = chat["messages"].as_array_mut().ok_or("messages")?;
    for row in rows.iter_mut() {
        if let Some(parts) = row.get_mut("content").and_then(Value::as_array_mut) {
            images(parts)
        }
    }
    if cache && let Some(last) = rows.iter_mut().rev().find(|row| row["role"] == "user") {
        if let Some(text) = last["content"].as_str().filter(|s| !s.is_empty()) {
            let parts = json!([{"type":"text","text":text}]);
            last["content"] = parts;
        }
        if let Some(tail) = last
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|parts| parts.last_mut())
            && tail.is_object()
            && !truthy(&tail["cache_control"])
        {
            tail["cache_control"] = json!({"type":"ephemeral"});
        }
    }
    Ok(())
}
