use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Tools(BTreeMap<String, (usize, bool)>);

fn reasoning(value: &str) -> Value {
    json!({"reasoning_content":value,"reasoning":value})
}

fn arguments(index: usize, text: &str) -> Value {
    json!({"tool_calls":[{"index":index,"function":{"arguments":text}}]})
}

impl Tools {
    pub fn content(&mut self, event: &Value) -> Option<Value> {
        let index = event["index"].to_string();
        let block = &event["content_block"];
        let delta = &event["delta"];
        match event["type"].as_str()? {
            "content_block_start" if block["type"] == "tool_use" => {
                let n = self.0.len();
                let input = &block["input"];
                let init = if input.as_object().is_some_and(|o| !o.is_empty())
                    || input.as_array().is_some_and(|a| !a.is_empty())
                    || input.as_str().is_some_and(|s| !s.is_empty())
                {
                    input.to_string()
                } else {
                    String::new()
                };
                self.0.insert(index, (n, init.is_empty()));
                let mut call = json!({"index":n,"type":"function","function":{"arguments":init}});
                if let Some(id) = block.get("id") {
                    call["id"] = id.clone();
                }
                if let Some(name) = block.get("name") {
                    call["function"]["name"] = name.clone();
                }
                Some(json!({"tool_calls":[call]}))
            }
            "content_block_start" => {
                if let Some(text) = block["text"].as_str().filter(|t| !t.is_empty()) {
                    Some(json!({"content":text}))
                } else {
                    block["thinking"]
                        .as_str()
                        .filter(|t| !t.is_empty())
                        .map(reasoning)
                }
            }
            "content_block_delta" => match delta["type"].as_str()? {
                "thinking_delta" => Some(reasoning(delta["thinking"].as_str().unwrap_or_default())),
                "text_delta" => Some(json!({"content":delta["text"].as_str().unwrap_or_default()})),
                "input_json_delta" => {
                    let (n, empty) = self.0.get_mut(&index)?;
                    let text = delta["partial_json"].as_str().unwrap_or_default();
                    if !text.is_empty() {
                        *empty = false;
                    }
                    Some(arguments(*n, text))
                }
                _ => None,
            },
            "content_block_stop" => {
                let (n, empty) = self.0.get_mut(&index)?;
                std::mem::take(empty).then(|| arguments(*n, "{}"))
            }
            _ => None,
        }
    }
}
