//! Transform one Responses event or a complete JSON response. A truncated
//! event stream never gains an invented finish reason.
use super::truthy;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    role: bool,
    next: usize,
    tools: BTreeMap<String, usize>,
    done: bool,
    error: bool,
}

#[derive(Deserialize)]
struct Packet {
    state: State,
    head: Value,
    mode: String,
    data: Value,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

fn counters(v: &Value) -> Option<Value> {
    if !v.is_object() {
        return None;
    }
    let prompt = number(&v["input_tokens"])
        .or_else(|| number(&v["prompt_tokens"]))
        .unwrap_or_default();
    let completion = number(&v["output_tokens"])
        .or_else(|| number(&v["completion_tokens"]))
        .unwrap_or_default();
    let total = number(&v["total_tokens"]).unwrap_or(prompt + completion);
    let mut usage =
        json!({"prompt_tokens":prompt,"completion_tokens":completion,"total_tokens":total});
    let cached = &v["input_tokens_details"]["cached_tokens"];
    let reason = &v["output_tokens_details"]["reasoning_tokens"];
    if !cached.is_null() {
        usage["prompt_tokens_details"] = json!({"cached_tokens":cached});
    }
    if !reason.is_null() {
        usage["completion_tokens_details"] = json!({"reasoning_tokens":reason});
    }
    Some(usage)
}

fn tool_id(item: &Value, first: &str, second: &str) -> Option<String> {
    [first, second]
        .into_iter()
        .filter_map(|k| item[k].as_str())
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

impl State {
    fn role(&mut self, mut delta: Value, full: bool) -> Value {
        if full || !self.role {
            delta["role"] = json!("assistant");
            self.role = true;
        }
        delta
    }

    fn call(&mut self, item: &Value, full: bool) -> Value {
        let index = self.next;
        self.next += 1;
        let key = tool_id(item, "id", "call_id").unwrap_or_else(|| format!("idx_{index}"));
        self.tools.insert(key, index);
        let id = tool_id(item, "call_id", "id").unwrap_or_else(|| {
            format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
        });
        let args = if full && truthy(&item["arguments"]) {
            item["arguments"].clone()
        } else {
            json!("")
        };
        let name = item["name"].as_str().unwrap_or_default();
        self.role(json!({"tool_calls":[{"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args}}]}),full)
    }
}

fn choice(head: &Value, delta: Value, reason: Option<&str>) -> Value {
    let mut chunk = head.clone();
    chunk["choices"] = json!([{"index":0,"delta":delta,"finish_reason":reason}]);
    chunk
}

fn full(head: &Value, state: &mut State, data: &Value, chunks: &mut Vec<Value>) {
    for item in data["output"].as_array().into_iter().flatten() {
        let delta = match item["type"].as_str() {
            Some("function_call") => state.call(item, true),
            Some("reasoning" | "message") => {
                let thinking = item["type"] == "reasoning";
                let parts = &item[if thinking { "summary" } else { "content" }];
                let text = parts
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<String>();
                if text.is_empty() {
                    continue;
                }
                let mut delta = json!({"role":"assistant"});
                delta[if thinking {
                    "reasoning_content"
                } else {
                    "content"
                }] = Value::String(text);
                delta
            }
            _ => continue,
        };
        chunks.push(choice(head, delta, None));
    }
    if chunks.is_empty()
        && let Some(s) = data["output_text"].as_str().filter(|s| !s.is_empty())
    {
        chunks.push(choice(head, json!({"role":"assistant","content":s}), None));
    }
}

#[path = "reply_event.rs"]
mod event;

pub(super) fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let Packet {
        mut state,
        head,
        mode,
        data,
    } = serde_json::from_slice(input).ok()?;
    if !head.is_object() {
        return None;
    }
    let mut chunks = Vec::new();
    let mut done = false;
    if !state.error && !state.done {
        let finish = match mode.as_str() {
            "json" => {
                full(&head, &mut state, &data, &mut chunks);
                Some(("stop", &data["usage"]))
            }
            "done" => Some(("stop", &Value::Null)),
            "event" => event::apply(&head, &mut state, &data, &mut chunks),
            _ => return None,
        };
        if let Some((reason, usage)) = finish {
            let reason = if state.next > 0 { "tool_calls" } else { reason };
            chunks.push(choice(&head, json!({}), Some(reason)));
            if let Some(counters) = counters(usage) {
                let mut summary = head;
                summary["choices"] = json!([]);
                summary["usage"] = counters;
                chunks.push(summary);
            }
            state.done = true;
            done = true;
        }
    }
    serde_json::to_vec(&json!({"state":state,"chunks":chunks,"done":done})).ok()
}

#[allow(dead_code)]
pub(crate) struct ResponsesStream {
    state: State,
    head: Value,
}

#[allow(dead_code)]
impl ResponsesStream {
    pub(crate) fn new(model: String, created: u64) -> Self {
        let id = format!("chatcmpl-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        Self {
            state: State::default(),
            head: json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
            }),
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        self.state.done
    }

    pub(crate) fn is_error(&self) -> bool {
        self.state.error
    }

    pub(crate) fn feed_event(&mut self, data: &Value) -> Vec<Value> {
        self.apply("event", data)
    }

    pub(crate) fn feed_json(&mut self, data: &Value) -> Vec<Value> {
        self.apply("json", data)
    }

    pub(crate) fn finish(&mut self) -> Vec<Value> {
        self.apply("done", &Value::Null)
    }

    fn apply(&mut self, mode: &str, data: &Value) -> Vec<Value> {
        let mut chunks = Vec::new();
        if !self.state.error && !self.state.done {
            let finish = match mode {
                "json" => {
                    full(&self.head, &mut self.state, data, &mut chunks);
                    Some(("stop", &data["usage"]))
                }
                "done" => Some(("stop", &Value::Null)),
                "event" => event::apply(&self.head, &mut self.state, data, &mut chunks),
                _ => return chunks,
            };
            if let Some((reason, usage)) = finish {
                let reason = if self.state.next > 0 { "tool_calls" } else { reason };
                chunks.push(choice(&self.head, json!({}), Some(reason)));
                if let Some(counters) = counters(usage) {
                    let mut summary = self.head.clone();
                    summary["choices"] = json!([]);
                    summary["usage"] = counters;
                    chunks.push(summary);
                }
                self.state.done = true;
            }
        }
        chunks
    }
}

#[cfg(test)]
#[path = "reply_tests.rs"]
mod tests;
