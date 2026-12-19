use super::{truthy, whitespace};
use serde_json::{Value, json};
use std::collections::HashSet;

fn text(v: &Value) -> String {
    let mut units = 0;
    v.as_str()
        .unwrap_or("")
        .trim_matches(whitespace)
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 200
        })
        .collect()
}

fn count(value: &Value) -> u64 {
    value
        .as_u64()
        .filter(|n| *n <= 9_007_199_254_740_991)
        .unwrap_or(0)
}

fn available(row: &Value) -> bool {
    !truthy(&row["disabled"])
        && !truthy(&row["imageGeneration"])
        && !truthy(&row["videoGeneration"])
        && !row["tags"].as_array().is_some_and(|tags| {
            tags.iter().filter_map(Value::as_str).any(|t| {
                matches!(
                    t.to_ascii_lowercase().as_str(),
                    "image_generation" | "video_generation" | "embedding"
                )
            })
        })
}

pub(super) fn models(rows: &[Value], region: &str) -> Result<Vec<Value>, &'static str> {
    let label = match region {
        "global" => "Global",
        "cn" => "CN",
        _ => return Err("region"),
    };
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut available_count = 0;
    for row in rows.iter().filter(|m| available(m)) {
        let Some(raw) = row["id"].as_str() else {
            continue;
        };
        let raw = raw.trim_matches(whitespace);
        if raw.is_empty() {
            continue;
        }
        available_count += 1;
        if truthy(&row["image_generation"])
            || truthy(&row["video_generation"])
            || row["modalities"]["output"]
                .as_array()
                .is_some_and(|a| !a.iter().any(|v| v == "text"))
        {
            continue;
        }
        let id = format!("{region}:{raw}");
        if id.encode_utf16().count() >= 200
            || id.chars().any(|c| whitespace(c) || c < ' ')
            || !seen.insert(id.clone())
        {
            return Err("invalid_id");
        }
        let name = text(&row["name"]);
        let input = if truthy(&row["maxInputTokens"]) {
            &row["maxInputTokens"]
        } else {
            &row["contextWindow"]["defaultLength"]
        };
        let reasoning = if truthy(&row["supportsReasoning"]) {
            &row["supportsReasoning"]
        } else {
            &row["onlyReasoning"]
        };
        let paid = if truthy(&row["paidVariantOf"]) {
            &row["paidVariantOf"]
        } else {
            &row["paid_variant_of"]
        };
        let mut model = json!({
            "id":id,"name":if name.is_empty(){&id}else{&name},"region":label,
            "context_length":count(input),"maxOutput":count(&row["maxOutputTokens"]),
            "reasoning":reasoning==&Value::Bool(true)||row["reasoning"]==true,
            "tool_call":row["supportsToolCall"]==true||row["tool_call"]==true,
            "paidVariantOf":text(paid),"credits":text(&row["credits"]),"promo":text(&row["promo_label"]),
            "promoCredits":text(&row["promo_credits"]),"tier":text(&row["tier"]),"vendor":text(&row["vendor"])
        });
        if row["supportsImages"] == true
            || row["modalities"]["input"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "image"))
        {
            model["modalities"] = json!({"input":["text","image"]});
        }
        result.push(model);
    }
    if available_count == 0 {
        return Err("empty");
    }
    if result.is_empty() {
        return Err("no_chat");
    }
    Ok(result)
}
