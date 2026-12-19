//! Build the provider system envelope without duplicating previously injected text.
use serde_json::{Value, json};
use std::sync::LazyLock;

static PROMPTS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../backend/providers/zai/prompts.json"
    ))
    .expect("Z.ai system prompts")
});

static GUIDANCE: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../backend/providers/zai/guidance.json"
    ))
    .expect("Z.ai guidance")
});

fn prompt(key: &str) -> &'static str {
    PROMPTS
        .get(key)
        .or_else(|| GUIDANCE.get(key))
        .and_then(Value::as_str)
        .expect("Z.ai prompt key")
}

fn text(s: &str) -> Value {
    json!({"type":"text","text":s})
}
fn cached(s: &str) -> Value {
    json!({"type":"text","text":s,"cache_control":{"type":"ephemeral"}})
}

pub(super) fn bootstrap(input: &Value, harness: bool) -> Result<Vec<Value>, String> {
    let list = match input {
        Value::Array(rows) => rows.clone(),
        Value::String(s) if !s.is_empty() => vec![text(s)],
        _ => vec![],
    };
    let identity = prompt("ZCODE_IDENTITY");
    let header = prompt("ZCODE_HARNESS");
    let mut style = prompt("ZCODE_OUTPUT_STYLE").to_owned();
    let mut tail = list.as_slice();
    let prefixed = tail.first().is_some_and(|b| b["text"] == identity);
    if !harness {
        let mut rows = Vec::new();
        if !prefixed {
            rows.push(text(identity))
        }
        rows.extend(list);
        return Ok(rows);
    }
    if prefixed {
        tail = &tail[1..]
    }
    if tail.first().is_some_and(|b| b["text"] == header) {
        tail = &tail[1..]
    }
    if let Some(first) = tail
        .first()
        .and_then(|b| b["text"].as_str())
        .filter(|s| s.starts_with(style.as_str()))
    {
        style = first.to_owned();
        tail = &tail[1..];
    }
    for block in tail {
        if block["type"] != "text" {
            return Err("System messages must contain text blocks only.".into());
        }
        if super::truthy(&block["text"]) {
            style.push_str("\n\n");
            style.push_str(&super::messages::string(block.get("text")));
        }
    }
    Ok(vec![text(identity), cached(header), cached(&style)])
}

fn includes(content: &Value, needle: &str) -> bool {
    match content {
        Value::String(s) => s.contains(needle),
        Value::Array(parts) => parts
            .iter()
            .any(|b| b["text"].as_str().is_some_and(|s| s.contains(needle))),
        _ => false,
    }
}

pub(super) fn guidance(out: &mut Value, policy: &Value, harness: bool) {
    for (flag, key) in [
        ("discussBeforeDiverging", "DISCUSS_BEFORE_DIVERGING"),
        ("executionPacing", "EXECUTION_PACING"),
    ] {
        if policy[flag] != true {
            continue;
        }
        let snippet = prompt(key);
        if includes(&out["system"], snippet)
            || out["messages"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    matches!(row["role"].as_str(), Some("system" | "developer"))
                        && includes(&row["content"], snippet)
                })
            })
        {
            continue;
        }
        let system = out["system"].as_array_mut().expect("bootstrap output");
        if harness {
            let last = system.last_mut().expect("output style");
            if let Value::String(s) = &mut last["text"] {
                s.push_str("\n\n");
                s.push_str(snippet)
            }
        } else {
            system.push(text(snippet))
        }
    }
}
