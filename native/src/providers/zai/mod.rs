//! Native generation conversion. Worker owns provider configuration and session metadata.
mod annotate;
mod messages;
mod reasoning;
mod system;
use super::truthy;
use serde_json::Value;

pub(super) fn blocks(chat: &Value) -> Value {
    messages::prepare(chat)
}
pub(super) fn annotations(chat: Value) -> Result<Value, &'static str> {
    annotate::prepare(chat)
}
