//! Only method metadata crosses this policy boundary. Keep request IDs in the transport.
use serde_json::{Value, json};
pub(super) fn incoming(method: &str, identified: bool) -> Value {
    match (identified, method) {
        (true, "") => json!({"action":"settle"}),
        (true, "ping") => json!({"action":"reply","result":{}}),
        (true, "roots/list") => json!({"action":"reply","result":{"roots":[]}}),
        (true, _) => {
            json!({"action":"reply","error":{"code":-32601,"message":format!("Polygate does not support {method}")}})
        }
        (false, "notifications/tools/list_changed") => json!({"action":"refresh"}),
        _ => json!({"action":"ignore"}),
    }
}
