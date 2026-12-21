//! Port of `chatToolGuard` from `vendor/bridge/server.js`. OpenCode requests carry
//! injected placeholder tools and renamed client tools, so calls are held until
//! their full name is known, checked against what the client offered, and
//! restored to the client's own name.
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const CONTRACT: &str =
    "Upstream returned a tool call not permitted by the client's offered tools or tool_choice";
const TOO_LARGE: &str = "Upstream exceeded the buffered tool-call limit";
const AFTER_END: &str = "Upstream sent choice data after its terminal event";
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_CALLS: usize = 128;

pub(super) struct ToolGuard {
    /// Wire name to the client's name.
    allowed: BTreeMap<String, String>,
    pending: BTreeMap<u64, BTreeMap<u64, Value>>,
    closed: BTreeSet<u64>,
    bytes: usize,
    calls: usize,
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn adds_nothing(delta: Option<&Map<String, Value>>) -> bool {
    delta.is_none_or(|d| d.iter().all(|(key, v)| key == "role" || is_empty(v)))
}

impl ToolGuard {
    pub fn new(allowed: BTreeMap<String, String>) -> Self {
        Self {
            allowed,
            pending: BTreeMap::new(),
            closed: BTreeSet::new(),
            bytes: 0,
            calls: 0,
        }
    }

    fn release(&mut self, index: u64) -> Result<Vec<Value>, &'static str> {
        self.pending
            .remove(&index)
            .into_iter()
            .flat_map(BTreeMap::into_values)
            .map(|mut call| {
                let wire = call["function"]["name"].as_str().unwrap_or_default();
                let name = self.allowed.get(wire).ok_or(CONTRACT)?;
                call["function"]["name"] = json!(name);
                Ok(call)
            })
            .collect()
    }

    fn hold(&mut self, index: u64, parts: &[Value]) -> Result<(), &'static str> {
        if !parts.is_empty() && self.allowed.is_empty() {
            return Err(CONTRACT);
        }
        for part in parts {
            let function = &part["function"];
            let valid = part.is_object()
                && (part["type"].is_null() || part["type"] == "function")
                && (function["name"].is_null() || function["name"].is_string())
                && (function["arguments"].is_null() || function["arguments"].is_string());
            if !valid {
                return Err(CONTRACT);
            }
            let id = part["id"].as_str().unwrap_or_default();
            let name = function["name"].as_str().unwrap_or_default();
            let args = function["arguments"].as_str().unwrap_or_default();
            self.bytes += id.len() + name.len() + args.len();
            let slot = part["index"].as_u64().unwrap_or(0);
            let calls = self.pending.entry(index).or_default();
            if !calls.contains_key(&slot) {
                self.calls += 1;
            }
            if self.bytes > MAX_BYTES || self.calls > MAX_CALLS {
                return Err(TOO_LARGE);
            }
            let call = calls.entry(slot).or_insert_with(
                || json!({"index":slot,"type":"function","function":{"name":"","arguments":""}}),
            );
            if !id.is_empty() {
                if call["id"].as_str().is_some_and(|known| known != id) {
                    return Err(CONTRACT);
                }
                call["id"] = json!(id);
            }
            for (key, part) in [("name", name), ("arguments", args)] {
                if !part.is_empty()
                    && let Value::String(text) = &mut call["function"][key]
                {
                    text.push_str(part);
                }
            }
            let known = call["function"]["name"].as_str().unwrap_or_default();
            if !self.allowed.keys().any(|wire| wire.starts_with(known)) {
                return Err(CONTRACT);
            }
        }
        Ok(())
    }

    /// Rewrites one chunk. `Ok(false)` means nothing is left to send yet.
    pub fn feed(&mut self, chunk: &mut Value) -> Result<bool, &'static str> {
        // Index-assignment on a non-object panics, so upstream shapes use `get_mut`.
        let choices = chunk.get_mut("choices").and_then(Value::as_array_mut);
        let Some(choices) = choices.map(std::mem::take) else {
            return Ok(true);
        };
        let mut kept = Vec::with_capacity(choices.len());
        for mut choice in choices {
            let index = choice["index"].as_u64().unwrap_or(0);
            if !is_empty(&choice["message"]["tool_calls"])
                || !choice["message"]["function_call"].is_null()
            {
                return Err(CONTRACT);
            }
            let has_message = choice["message"].is_object();
            if let Some(object) = choice.as_object_mut() {
                object.retain(|key, v| key != "message" || !v.is_null());
            }
            let mut incoming = Value::Null;
            if let Some(delta) = choice.get_mut("delta").and_then(Value::as_object_mut) {
                incoming = delta.remove("tool_calls").unwrap_or_default();
                if delta.remove("function_call").is_some_and(|v| !v.is_null()) {
                    return Err(CONTRACT);
                }
            }
            if self.closed.contains(&index) {
                // OpenCode Free repeats the finished choice beside final usage.
                if !has_message && is_empty(&incoming) && adds_nothing(choice["delta"].as_object())
                {
                    continue;
                }
                return Err(AFTER_END);
            }
            let held = !is_empty(&incoming);
            if held {
                self.hold(index, incoming.as_array().ok_or(CONTRACT)?)?;
            }
            if let Some(reason) = choice["finish_reason"].as_str().map(str::to_owned) {
                let calls = self.release(index)?;
                if !calls.is_empty() {
                    if !choice["delta"].is_object() {
                        choice["delta"] = json!({});
                    }
                    choice["delta"]["tool_calls"] = Value::Array(calls);
                } else if matches!(reason.as_str(), "tool_calls" | "function_call") {
                    return Err(CONTRACT);
                }
                self.closed.insert(index);
            } else if held && choice["delta"].as_object().is_none_or(Map::is_empty) {
                continue;
            }
            kept.push(choice);
        }
        let keep = !kept.is_empty() || !chunk["usage"].is_null();
        chunk["choices"] = Value::Array(kept);
        Ok(keep)
    }

    /// Releases calls from choices the upstream ended with only `[DONE]`.
    pub fn finish(&mut self) -> Result<Option<Value>, &'static str> {
        let open: Vec<u64> = self.pending.keys().copied().collect();
        let mut choices = Vec::new();
        for index in open {
            let calls = self.release(index)?;
            self.closed.insert(index);
            choices.push(
                json!({"index":index,"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}),
            );
        }
        Ok((!choices.is_empty())
            .then(|| json!({"object":"chat.completion.chunk","choices":choices})))
    }
}
