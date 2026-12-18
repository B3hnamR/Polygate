use super::common::{id, thinking};
use super::events::{emit, string};
use serde_json::{Value, json};
use std::collections::HashMap;

struct Block {
    kind: &'static str,
    name: String,
    id: String,
    value: String,
}

#[derive(Default)]
pub(super) struct Message {
    active: Option<&'static str>,
    next: usize,
    pending: Vec<Block>,
    tools: HashMap<u64, usize>,
}

fn start(out: &mut Vec<u8>, index: usize, kind: &str) {
    let block = if kind == "text" {
        json!({"type":"text","text":""})
    } else {
        json!({"type":"thinking","thinking":"","signature":""})
    };
    emit(
        out,
        "content_block_start",
        json!({"index":index,"content_block":block}),
    );
}

fn delta(out: &mut Vec<u8>, index: usize, kind: &str, value: &str) {
    let part = match kind {
        "text" => json!({"type":"text_delta","text":value}),
        "thinking" => json!({"type":"thinking_delta","thinking":value}),
        _ => json!({"type":"input_json_delta","partial_json":value}),
    };
    emit(
        out,
        "content_block_delta",
        json!({"index":index,"delta":part}),
    );
}

impl Message {
    pub fn begin(&self, model: &str, out: &mut Vec<u8>) {
        emit(
            out,
            "message_start",
            json!({"message":{"id":id("msg_",24),"type":"message",
            "role":"assistant","model":model,"content":[],"stop_reason":null,
            "stop_sequence":null,"usage":{"input_tokens":0,"output_tokens":0}}}),
        );
    }
    fn close(&mut self, out: &mut Vec<u8>) {
        if self.active.take().is_some() {
            emit(out, "content_block_stop", json!({"index":self.next}));
            self.next += 1;
        }
    }
    fn text(&mut self, kind: &'static str, value: &str, out: &mut Vec<u8>) {
        if value.is_empty() {
            return;
        }
        if let Some(last) = self.pending.last_mut() {
            if last.kind == kind {
                last.value.push_str(value);
            } else {
                self.pending.push(Block {
                    kind,
                    name: String::new(),
                    id: String::new(),
                    value: value.into(),
                });
            }
            return;
        }
        if self.active != Some(kind) {
            self.close(out);
            start(out, self.next, kind);
            self.active = Some(kind);
        }
        delta(out, self.next, kind, value);
    }

    pub fn feed(&mut self, d: &Value, out: &mut Vec<u8>) {
        self.text("text", string(&d["content"]), out);
        if let Some(reason) = thinking(d) {
            self.text("thinking", reason, out);
        }
        // After the first tool, later fragments can target any prior call.
        // Keep contiguous blocks in their first-seen order until finalization.
        for call in d["tool_calls"].as_array().into_iter().flatten() {
            self.close(out);
            let key = call["index"].as_u64().unwrap_or(0);
            let index = *self.tools.entry(key).or_insert_with(|| {
                self.pending.push(Block {
                    kind: "tool_use",
                    name: String::new(),
                    id: String::new(),
                    value: String::new(),
                });
                self.pending.len() - 1
            });
            let block = &mut self.pending[index];
            if block.id.is_empty() {
                block.id.push_str(string(&call["id"]));
            }
            block.name.push_str(string(&call["function"]["name"]));
            block.value.push_str(string(&call["function"]["arguments"]));
        }
    }

    pub fn finish(&mut self, reason: &str, usage: Value, out: &mut Vec<u8>) {
        self.close(out);
        for (i, mut block) in self.pending.drain(..).enumerate() {
            let index = self.next + i;
            if block.kind == "tool_use" {
                if block.id.is_empty() {
                    block.id = id("toolu_", 16);
                }
                if block.name.is_empty() {
                    block.name = "unknown".into();
                }
                if block.value.is_empty() {
                    block.value = "{}".into();
                }
                emit(
                    out,
                    "content_block_start",
                    json!({"index":index,"content_block":{
                    "type":"tool_use","id":block.id,"name":block.name,"input":{}}}),
                );
            } else {
                start(out, index, block.kind);
            }
            delta(out, index, block.kind, &block.value);
            emit(out, "content_block_stop", json!({"index":index}));
        }
        let stop = match reason {
            "length" => "max_tokens",
            "tool_calls" | "function_call" => "tool_use",
            _ => "end_turn",
        };
        emit(
            out,
            "message_delta",
            json!({"delta":{"stop_reason":stop,"stop_sequence":null},"usage":usage}),
        );
        emit(out, "message_stop", json!({}));
        out.extend_from_slice(b"data: [DONE]\n\n");
    }
}
