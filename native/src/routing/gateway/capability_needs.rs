use super::{ModelRecord, Needs, Value};

/// Coarse selection estimate only. Billing uses the independent token ledger.
pub fn needs_of(chat: &Value) -> Needs {
    let mut needs = Needs::default();
    let mut chars = 0;
    let size = |value: &Value| value.to_string().encode_utf16().count();
    if chat["tools"]
        .as_array()
        .is_some_and(|tools| !tools.is_empty())
    {
        needs.tools = true;
        chars += size(&chat["tools"]);
    }
    for msg in chat["messages"].as_array().into_iter().flatten() {
        if msg["role"] == "tool" {
            needs.tools = true;
        }
        if msg["tool_calls"]
            .as_array()
            .is_some_and(|calls| !calls.is_empty())
        {
            needs.tools = true;
            chars += size(&msg["tool_calls"]);
        }
        if let Some(text) = msg["content"].as_str() {
            chars += text.encode_utf16().count();
        }
        for part in msg["content"].as_array().into_iter().flatten() {
            if matches!(
                part["type"].as_str(),
                Some("image_url" | "input_image" | "image")
            ) {
                needs.images = true;
            } else if let Some(text) = part["text"].as_str() {
                chars += text.encode_utf16().count();
            }
        }
    }
    needs.tokens = chars.div_ceil(4) as u64;
    needs
}

fn lacks(m: &ModelRecord, n: Needs) -> Option<&'static str> {
    if n.tools && !m.tools {
        Some("no tool support")
    } else if n.images && m.images == Some(false) {
        Some("text only")
    } else if m.context > 0 && n.tokens > m.context {
        Some("context too small")
    } else {
        None
    }
}

pub(super) fn fits_needs(m: &ModelRecord, n: Needs) -> bool {
    lacks(m, n).is_none()
}

pub fn capability_skips<'a>(
    settings: &Value,
    asked: &str,
    usable: &'a [ModelRecord],
    picks: &[ModelRecord],
    needs: Needs,
) -> Vec<(&'a str, &'static str)> {
    let auto = |s: &str| matches!(s, "" | "auto" | "auto:fast" | "auto:smart");
    if !auto(asked)
        && !settings["chains"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| {
                c["enabled"] != false
                    && c["name"] == asked
                    && c["models"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .any(auto)
            })
    {
        return vec![];
    }
    // When every model lacks a listed capability the selector relaxes the filter.
    if !usable.iter().any(|m| fits_needs(m, needs)) {
        return vec![];
    }
    let chosen: std::collections::HashSet<_> = picks.iter().map(|m| m.id.as_str()).collect();
    let mut skipped: Vec<_> = usable
        .iter()
        .filter(|m| !chosen.contains(m.id.as_str()))
        .filter_map(|m| lacks(m, needs).map(|reason| (m, reason)))
        .collect();
    skipped.sort_by_key(|(m, _)| {
        (
            m.priority,
            std::cmp::Reverse(m.score - m.penalty),
            m.latency == 0,
            m.latency,
        )
    });
    skipped
        .into_iter()
        .take(5)
        .map(|(m, reason)| (m.id.as_str(), reason))
        .collect()
}

pub fn preview_reason(reason: &str, needs: Needs) -> String {
    if reason != "context too small" {
        return reason.into();
    }
    let digits = needs.tokens.to_string();
    let mut formatted = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(c);
    }
    format!("context too small for approximately {formatted} tokens")
}

#[test]
fn capability_reasons_respect_unknown_limits() {
    let mut model = ModelRecord {
        tools: false,
        ..Default::default()
    };
    let mut needs = Needs {
        tools: true,
        images: true,
        tokens: 9000,
    };
    assert_eq!(lacks(&model, needs), Some("no tool support"));
    needs.tools = false;
    assert_eq!(lacks(&model, needs), None);
    model.tools = true;
    needs.tools = true;
    needs.tokens = 999999;
    assert_eq!(lacks(&model, needs), None);
    model.images = Some(false);
    assert_eq!(lacks(&model, needs), Some("text only"));
    needs.images = false;
    needs.tokens = 9000;
    model.context = 8000;
    assert!(preview_reason(lacks(&model, needs).unwrap(), needs).contains("9,000 tokens"));
}
