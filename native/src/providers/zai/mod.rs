//! Native generation conversion. Worker owns provider configuration and session metadata.
mod annotate;
mod messages;
mod reasoning;
mod request;
mod system;
mod tools;
use super::truthy;
use serde_json::Value;

pub(super) fn blocks(chat: &Value) -> Value {
    messages::prepare(chat)
}
pub(super) fn annotations(chat: Value) -> Result<Value, &'static str> {
    annotate::prepare(chat)
}

pub(super) fn generation(model: &str, input: &Value) -> Value {
    match request::build(model, input) {
        Ok(body) => serde_json::json!({"body":body}),
        Err(message) => serde_json::json!({"invalid":message}),
    }
}

#[allow(dead_code)]
pub(crate) fn build_request(model: &str, input: &Value) -> Result<Value, String> {
    request::build(model, input)
}
