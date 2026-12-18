use super::common::{id, now, thinking};
use super::events::{emit, string};
use super::output_order::Order;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
struct Item {
    value: Value,
    parts: Vec<String>,
    buffer: String,
    ready: bool,
    announced: bool,
    message: bool,
}

pub(super) struct Responses {
    id: String,
    created: u64,
    items: Vec<Item>,
    calls: HashMap<u64, usize>,
    message: Option<usize>,
    order: Order,
}

impl Default for Responses {
    fn default() -> Self {
        Self {
            id: id("resp_", 24),
            created: now(),
            items: vec![],
            calls: HashMap::new(),
            message: None,
            order: Order::default(),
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

    fn append(&mut self, i: usize, part: &str, out: &mut Vec<u8>) {
        let item = &mut self.items[i];
        if !part.is_empty() {
            item.buffer.push_str(part);
            item.parts.push(part.to_owned());
        }
        if !item.ready {
            return;
        }
        if !item.announced {
            item.announced = true;
            item.value["status"] = json!("in_progress");
            self.order.send(
                i,
                "response.output_item.added",
                json!({"output_index":i,"item":item.value}),
                out,
            );
            if item.message {
                self.order.send(
                    i,
                    "response.content_part.added",
                    json!({"output_index":i,"content_index":0,
                    "part":{"type":"output_text","text":"","annotations":[]}}),
                    out,
                );
            }
        }
        for part in item.parts.drain(..) {
            if item.message {
                self.order.send(
                    i,
                    "response.output_text.delta",
                    json!({"output_index":i,"content_index":0,"delta":part}),
                    out,
                );
            } else {
                self.order.send(
                    i,
                    "response.function_call_arguments.delta",
                    json!({"output_index":i,"item_id":item.value["id"],"delta":part}),
                    out,
                );
            }
        }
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
}

#[path = "response_finish.rs"]
mod finish;
