use serde_json::Value;
use std::collections::HashSet;

pub(super) fn system(row: &Value) -> bool {
    matches!(row["role"].as_str(), Some("system" | "developer"))
}

fn id(call: &Value) -> Option<&str> {
    ["id", "call_id"]
        .into_iter()
        .find_map(|k| call[k].as_str().filter(|s| !s.is_empty()))
}

/// Preserve contiguous tool results (system inserts are transparent). Eliminate
/// calls left without a response and responses whose call has been dropped.
pub(super) fn sanitize(rows: &mut Vec<Value>) {
    let mut active = HashSet::<String>::new();
    let mut kept = HashSet::new();
    rows.retain(|row| {
        match row["role"].as_str() {
            Some("assistant") => {
                active.clear();
                if let Some(calls) = row["tool_calls"].as_array() {
                    active.extend(calls.iter().filter_map(id).map(str::to_owned));
                }
            }
            Some("tool") => {
                let Some(key) = row["tool_call_id"].as_str() else {
                    return false;
                };
                if !active.remove(key) {
                    return false;
                }
                kept.insert(key.to_owned());
            }
            _ if !system(row) => active.clear(),
            _ => {}
        }
        true
    });
    for row in rows {
        if row["role"] != "assistant" {
            continue;
        }
        let Some(calls) = row.get_mut("tool_calls").and_then(Value::as_array_mut) else {
            continue;
        };
        if calls.is_empty() {
            continue;
        }
        calls.retain(|call| id(call).is_some_and(|key| kept.contains(key)));
        if calls.is_empty() {
            row.as_object_mut().unwrap().shift_remove("tool_calls");
            if row["content"].is_null() {
                row["content"] = Value::String(String::new());
            }
        }
    }
}
