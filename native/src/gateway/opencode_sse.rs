//! OpenAI Responses API SSE -> Chat Completions chunk SSE translator for OpenCode Free.
//! Handles text deltas, reasoning deltas, streamed tool calls with alias restoration,
//! terminal finish reasons, and in-stream error events without Bun.
#![allow(dead_code)]
use super::opencode_framing::{extract_responses_finish_reason, extract_stream_error};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct ResponsesSseTranslator {
    id: String,
    model: String,
    created: u64,
    alias_to_original: BTreeMap<String, String>,
    tool_calls_by_item: BTreeMap<String, usize>,
    next_tool_index: usize,
    sent_role: bool,
    finished: bool,
}

impl ResponsesSseTranslator {
    pub fn new(
        id: impl Into<String>,
        model: impl Into<String>,
        created: u64,
        alias_to_original: BTreeMap<String, String>,
    ) -> Self {
        Self {
            id: id.into(),
            model: model.into(),
            created,
            alias_to_original,
            tool_calls_by_item: BTreeMap::new(),
            next_tool_index: 0,
            sent_role: false,
            finished: false,
        }
    }

    fn restore_name(&self, raw: &str) -> String {
        self.alias_to_original
            .get(raw)
            .cloned()
            .unwrap_or_else(|| raw.to_owned())
    }

    fn chunk(&mut self, delta: Value, finish_reason: Option<&str>, usage: Option<Value>) -> String {
        let mut choice = json!({ "index": 0, "delta": delta });
        if let Some(reason) = finish_reason {
            choice["finish_reason"] = Value::String(reason.to_owned());
        } else {
            choice["finish_reason"] = Value::Null;
        }
        let mut payload = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [choice],
        });
        if let Some(u) = usage {
            payload["usage"] = u;
        }
        format!("data: {payload}\n\n")
    }

    fn ensure_role(&mut self, out: &mut Vec<String>) {
        if !self.sent_role {
            self.sent_role = true;
            out.push(self.chunk(json!({ "role": "assistant" }), None, None));
        }
    }

    /// Translates one raw SSE `data:` payload into zero or more OpenAI SSE frames.
    pub fn push_data(&mut self, raw: &str) -> Result<Vec<String>, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || self.finished {
            return Ok(Vec::new());
        }
        if trimmed == "[DONE]" {
            self.finished = true;
            return Ok(vec!["data: [DONE]\n\n".to_owned()]);
        }
        let event: Value = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
        let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        let mut out = Vec::new();

        if ev_type == "error" || ev_type == "response.failed" {
            let msg = extract_stream_error(&event)
                .or_else(|| event.get("response").and_then(extract_stream_error))
                .unwrap_or_else(|| "Upstream stream failed".to_owned());
            self.finished = true;
            return Err(msg);
        }

        match ev_type {
            "response.output_text.delta" => {
                if let Some(text) = event.get("delta").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    self.ensure_role(&mut out);
                    out.push(self.chunk(json!({ "content": text }), None, None));
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(text) = event.get("delta").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    self.ensure_role(&mut out);
                    out.push(self.chunk(json!({ "reasoning_content": text }), None, None));
                }
            }
            "response.output_item.added" => {
                if let Some(item) = event.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let item_id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let call_id = item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| item_id.clone());
                    let raw_name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    let name = self.restore_name(raw_name);
                    let idx = *self.tool_calls_by_item.entry(item_id).or_insert_with(|| {
                        let i = self.next_tool_index;
                        self.next_tool_index += 1;
                        i
                    });
                    self.ensure_role(&mut out);
                    out.push(self.chunk(
                        json!({
                            "tool_calls": [{
                                "index": idx,
                                "id": call_id,
                                "type": "function",
                                "function": { "name": name, "arguments": "" }
                            }]
                        }),
                        None,
                        None,
                    ));
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let item_id = event.get("item_id").and_then(Value::as_str).unwrap_or("");
                    let idx = self.tool_calls_by_item.get(item_id).copied().unwrap_or(0);
                    self.ensure_role(&mut out);
                    out.push(self.chunk(
                        json!({
                            "tool_calls": [{
                                "index": idx,
                                "function": { "arguments": delta }
                            }]
                        }),
                        None,
                        None,
                    ));
                }
            }
            "response.completed" | "response.incomplete" => {
                let reason = extract_responses_finish_reason(&event, self.next_tool_index > 0);
                let usage = event.get("response").and_then(|r| r.get("usage")).map(|u| {
                    let prompt = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let completion = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    json!({
                        "prompt_tokens": prompt,
                        "completion_tokens": completion,
                        "total_tokens": prompt + completion,
                    })
                });
                self.ensure_role(&mut out);
                out.push(self.chunk(json!({}), Some(reason), usage));
                out.push("data: [DONE]\n\n".to_owned());
                self.finished = true;
            }
            _ => {}
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_text_reasoning_tool_calls_and_errors() {
        let mut aliases = BTreeMap::new();
        aliases.insert("pg_read".into(), "read".into());
        let mut tx = ResponsesSseTranslator::new("chatcmpl-1", "glm-5.3-flash", 100, aliases);

        let r = tx
            .push_data(r#"{"type":"response.reasoning_summary_text.delta","delta":"think"}"#)
            .unwrap();
        assert_eq!(r.len(), 2); // role + reasoning delta
        assert!(r[0].contains("\"role\":\"assistant\""));
        assert!(r[1].contains("\"reasoning_content\":\"think\""));

        let t = tx
            .push_data(r#"{"type":"response.output_text.delta","delta":"hello"}"#)
            .unwrap();
        assert_eq!(t.len(), 1);
        assert!(t[0].contains("\"content\":\"hello\""));

        let added = tx
            .push_data(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"pg_read"}}"#)
            .unwrap();
        assert!(added[0].contains("\"name\":\"read\""));
        assert!(added[0].contains("\"id\":\"call_1\""));

        let args = tx
            .push_data(r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":\"a\"}"}"#)
            .unwrap();
        assert!(args[0].contains("\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\""));

        let done = tx
            .push_data(r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":5,"output_tokens":7}}}"#)
            .unwrap();
        assert_eq!(done.len(), 2);
        assert!(done[0].contains("\"finish_reason\":\"tool_calls\""));
        assert!(done[0].contains("\"total_tokens\":12"));
        assert_eq!(done[1], "data: [DONE]\n\n");

        let mut err_tx = ResponsesSseTranslator::new("c2", "m", 1, BTreeMap::new());
        let err = err_tx
            .push_data(r#"{"type":"response.failed","response":{"error":{"message":"boom"}}}"#)
            .unwrap_err();
        assert_eq!(err, "boom");
    }
}
