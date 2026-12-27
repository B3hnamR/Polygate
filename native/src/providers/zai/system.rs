//! Build the provider system envelope without duplicating previously injected text.
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct Prompts {
    zcode_identity: String,
    zcode_harness: String,
    zcode_output_style: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct Guidance {
    discuss_before_diverging: String,
    execution_pacing: String,
}

static PROMPTS: LazyLock<Prompts> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../shared/zai/prompts.json"))
        .expect("Z.ai system prompts")
});

static GUIDANCE: LazyLock<Guidance> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../shared/zai/guidance.json"))
        .expect("Z.ai guidance")
});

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
    let identity = PROMPTS.zcode_identity.as_str();
    let header = PROMPTS.zcode_harness.as_str();
    let mut style = PROMPTS.zcode_output_style.clone();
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
    for (flag, snippet) in [
        (
            "discussBeforeDiverging",
            GUIDANCE.discuss_before_diverging.as_str(),
        ),
        ("executionPacing", GUIDANCE.execution_pacing.as_str()),
    ] {
        if policy[flag] != true {
            continue;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_caps_effort_and_keeps_caller_history() {
        let input = json!({
            "cap": 1024,
            "policy": {"enabled": true, "maxEffort": "high", "thinkingHistory": "follow_client"},
            "source": {
                "messages": [{"role":"user","content":"hello"}],
                "reasoning_effort": "ultra",
                "thinking": {"clear_thinking": false}
            }
        });
        let body = super::super::request::build("glm-5.4", &input).unwrap();
        assert_eq!(body["output_config"]["effort"], "high");
        assert_eq!(body["thinking"]["clear_thinking"], false);
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn guidance_preserves_instructions_and_is_idempotent_in_both_modes() {
        let policy = json!({"discussBeforeDiverging": true, "executionPacing": true});
        for harness in [false, true] {
            let blocks = bootstrap(&json!("Caller instructions"), harness).unwrap();
            let mut out = json!({"system": blocks, "messages": []});
            guidance(&mut out, &policy, harness);
            let once = out.clone();
            guidance(&mut out, &policy, harness);
            assert_eq!(out, once);
            let system = out["system"].as_array().unwrap();
            assert_eq!(system.len(), if harness { 3 } else { 4 });
            let text = system
                .iter()
                .map(|b| b["text"].as_str().unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            for snippet in [
                "Caller instructions",
                GUIDANCE.discuss_before_diverging.as_str(),
                GUIDANCE.execution_pacing.as_str(),
            ] {
                assert!(!snippet.is_empty());
                assert_eq!(text.matches(snippet).count(), 1);
            }
        }
    }
}
