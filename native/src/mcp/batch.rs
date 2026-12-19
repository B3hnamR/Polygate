//! An ordered, side-effect-free plan for one JSON-RPC envelope.
//! IDs and parameters remain in the worker. Authorization is checked at execution time.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Envelope {
    version: bool,
    method: Option<String>,
    identified: bool,
    notification: bool,
}

fn classify(row: &Envelope) -> &'static str {
    if !row.version || row.method.is_none() {
        return if row.identified { "invalid" } else { "skip" };
    }
    if row.notification {
        return "skip";
    }
    match row.method.as_deref() {
        Some("initialize") => "initialize",
        Some("ping") => "ping",
        Some("tools/list") => "tools/list",
        Some("tools/call") => "tools/call",
        _ => "unsupported",
    }
}

pub(super) fn plan(batch: bool, count: usize, rows: &[Envelope]) -> Option<Value> {
    if batch && !(1..=100).contains(&count) {
        return Some(json!({"error":-32600}));
    }
    if !batch && count == 0 {
        return Some(json!({"error":-32700}));
    }
    if (!batch && count != 1) || rows.len() != count {
        return None;
    }
    let actions: Vec<_> = rows.iter().map(classify).collect();
    Some(json!({"actions":actions}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignore_notifications_and_preserve_order() {
        let rows: Vec<Envelope> = serde_json::from_value(json!([
            {"version":true,"method":"tools/call","identified":false,"notification":true},
            {"version":false,"method":"tools/call","identified":true,"notification":false},
            {"version":true,"method":"ping","identified":true,"notification":false}
        ]))
        .unwrap();
        assert_eq!(
            plan(true, 3, &rows).unwrap()["actions"],
            json!(["skip", "invalid", "ping"])
        );
        assert_eq!(plan(true, 101, &[]).unwrap()["error"], -32600);
        assert!(plan(false, 1, &rows).is_none());
    }
}
