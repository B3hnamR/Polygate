use super::common::{id, now, thinking};
use super::events::{emit, string};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
struct Item {
    value: Value,
    parts: Vec<String>,
    buffer: String,
    ready: bool,
    message: bool,
}

pub(super) struct Responses {
    id: String,
    created: u64,
    items: Vec<Item>,
    calls: HashMap<u64, usize>,
    message: Option<usize>,
    next: usize,
}

impl Default for Responses {
    fn default() -> Self {
        Self {
            id: id("resp_", 24),
            created: now(),
            items: vec![],
            calls: HashMap::new(),
            message: None,
            next: 0,
        }
    }
}

impl Responses {
    fn envelope(&self, model: &str, status: &str) -> Value {
        json!({"id":self.id,"object":"response","created_at":self.created,
            "status":status,"model":model,"output":[]})
    }

    pub fn begin(&self, model: &str, out: &mut Vec<u8>) {
        emit(
            out,
            "response.created",
            json!({"response":self.envelope(model,"in_progress")}),
        );
    }

    // Only announce a later item once every earlier call has a name and ID.
    fn flush(&mut self, out: &mut Vec<u8>) {
        while let Some(item) = self.items.get_mut(self.next) {
            if !item.ready {
                break;
            }
            let i = self.next;
            self.next += 1;
            item.value["status"] = json!("in_progress");
            emit(
                out,
                "response.output_item.added",
                json!({"output_index":i,"item":item.value}),
            );
            if item.message {
                emit(
                    out,
                    "response.content_part.added",
                    json!({"output_index":i,"content_index":0,
                    "part":{"type":"output_text","text":"","annotations":[]}}),
                );
            }
            for part in item.parts.drain(..) {
                send_part(i, item.message, &item.value, &part, out);
            }
        }
    }

    fn append(&mut self, i: usize, part: &str, out: &mut Vec<u8>) {
        let item = &mut self.items[i];
        if !part.is_empty() {
            item.buffer.push_str(part);
            if i < self.next {
                send_part(i, item.message, &item.value, part, out);
            } else {
                item.parts.push(part.to_owned());
            }
        }
        self.flush(out);
    }

    pub fn feed(&mut self, d: &Value, out: &mut Vec<u8>) {
        if let Some(reason) = thinking(d) {
            emit(
                out,
                "response.reasoning_text.delta",
                json!({"delta":reason}),
            );
        }
        let text = string(&d["content"]);
        if !text.is_empty() {
            let i = *self.message.get_or_insert_with(|| {
                self.items.push(Item {
                    value: json!({"type":"message","role":"assistant","content":[]}),
                    message: true,
                    ready: true,
                    ..Item::default()
                });
                self.items.len() - 1
            });
            self.append(i, text, out);
        }
        for call in d["tool_calls"].as_array().into_iter().flatten() {
            let key = call["index"].as_u64().unwrap_or(0);
            let i = *self.calls.entry(key).or_insert_with(|| {
                self.items.push(Item {
                    value: json!({"type":"function_call","id":id("fc_",16),
                    "call_id":"","name":"","arguments":""}),
                    ..Item::default()
                });
                self.items.len() - 1
            });
            let item = &mut self.items[i];
            if !item.ready {
                if item.value["call_id"] == "" {
                    item.value["call_id"] = json!(string(&call["id"]));
                }
                item.value["name"] = json!(format!(
                    "{}{}",
                    string(&item.value["name"]),
                    string(&call["function"]["name"])
                ));
                item.ready = item.value["name"] != "" && item.value["call_id"] != "";
            }
            self.append(i, string(&call["function"]["arguments"]), out);
        }
    }

    pub fn finish(&mut self, model: &str, reason: &str, usage: Value, out: &mut Vec<u8>) {
        for (i, item) in self.items.iter_mut().enumerate() {
            if !item.ready {
                if item.value["call_id"] == "" {
                    item.value["call_id"] = json!(format!("call_{i}"));
                }
                if item.value["name"] == "" {
                    item.value["name"] = json!("unknown");
                }
                item.ready = true;
            }
        }
        self.flush(out);
        let incomplete = match reason {
            "length" => Some("max_output_tokens"),
            "content_filter" => Some("content_filter"),
            _ => None,
        };
        let status = if incomplete.is_some() {
            "incomplete"
        } else {
            "completed"
        };
        let mut response = self.envelope(model, status);
        if let Some(reason) = incomplete {
            response["incomplete_details"] = json!({"reason":reason});
        }
        if let Some(i) = self.message {
            emit(
                out,
                "response.output_text.done",
                json!({"output_index":i,"content_index":0,"text":self.items[i].buffer}),
            );
        }
        for (i, item) in self.items.iter_mut().enumerate() {
            item.value["status"] = json!(status);
            if item.message {
                item.value["id"] = json!(format!("msg_{}", self.id));
                item.value["content"] =
                    json!([{"type":"output_text","text":item.buffer,"annotations":[]}]);
            } else {
                item.value["arguments"] = json!(item.buffer);
                emit(
                    out,
                    "response.function_call_arguments.done",
                    json!({"output_index":i,"item_id":item.value["id"],"arguments":item.buffer}),
                );
            }
        }
        let mut output = Vec::new();
        for (i, item) in self.items.drain(..).enumerate() {
            emit(
                out,
                "response.output_item.done",
                json!({"output_index":i,"item":item.value}),
            );
            output.push(item.value);
        }
        response["output"] = Value::Array(output);
        response["usage"] = usage;
        emit(
            out,
            &format!("response.{status}"),
            json!({"response":response}),
        );
    }
}

fn send_part(i: usize, message: bool, item: &Value, part: &str, out: &mut Vec<u8>) {
    if message {
        emit(
            out,
            "response.output_text.delta",
            json!({"output_index":i,"content_index":0,"delta":part}),
        );
    } else {
        emit(
            out,
            "response.function_call_arguments.delta",
            json!({"output_index":i,"item_id":item["id"],"delta":part}),
        );
    }
}
