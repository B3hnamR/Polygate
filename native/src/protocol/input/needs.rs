use super::shared::array;
use serde_json::{Value, json};

// The reference estimates one token per four JavaScript string units.
// Count UTF-16 code units, not bytes or Rust Unicode scalar values.
fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn requirements(chat: &Value) -> Value {
    let mut tools = !array(&chat["tools"]).is_empty();
    let mut images = false;
    let mut chars = if tools {
        units(&chat["tools"].to_string())
    } else {
        0
    };
    for m in array(&chat["messages"]) {
        let calls = &m["tool_calls"];
        if m["role"] == "tool" || !array(calls).is_empty() {
            tools = true;
            if !calls.is_null() {
                chars += units(&calls.to_string());
            }
        }
        match &m["content"] {
            Value::String(s) => chars += units(s),
            Value::Array(parts) => {
                for part in parts {
                    if matches!(
                        part["type"].as_str(),
                        Some("image_url" | "image" | "input_image")
                    ) {
                        images = true;
                    } else if let Some(s) = part["text"].as_str() {
                        chars += units(s);
                    }
                }
            }
            _ => {}
        }
    }
    json!({"tools":tools,"images":images,"tokens":chars.div_ceil(4)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_image_data_and_preserves_surrogate_pairs() {
        let chat = json!({"messages":[{"role":"tool","content":[
            {"type":"text","text":"abc🌊"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}
        ]}]});
        assert_eq!(
            requirements(&chat),
            json!({"tools":true,"images":true,"tokens":2})
        );
    }
}
