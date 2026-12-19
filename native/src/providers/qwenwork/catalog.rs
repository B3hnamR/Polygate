use super::{truthy, whitespace};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

static DEFAULTS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../backend/providers/qwenwork/catalog.json"
    ))
    .expect("QwenWork model manifest")
});

fn number(v: &Value) -> Option<f64> {
    let n = match v {
        Value::Bool(true) => 1.,
        Value::String(s) => s.trim_matches(whitespace).parse::<f64>().ok()?,
        _ => v.as_f64()?,
    };
    (n.is_finite() && n != 0.).then_some(n)
}

fn price(v: &Value) -> String {
    let Some(n) = v.as_f64() else {
        return String::new();
    };
    if n == 0. {
        return "×0".into();
    }
    if n.abs() >= 1e21 || n.abs() < 1e-6 {
        let scientific = format!("×{n:e}");
        return if n.abs() >= 1e21 {
            scientific.replace('e', "e+")
        } else {
            scientific
        };
    }
    format!("×{n}")
}

pub(super) fn models(rows: &[Value]) -> Result<Vec<Value>, &'static str> {
    let defaults = DEFAULTS["models"].as_array().expect("models");
    let aliases = DEFAULTS["aliases"].as_object().expect("aliases");
    // serde_json preserve_order keeps the first position for a frontier replacement.
    let mut selected = Map::new();
    for row in rows {
        let Some(id) = row["key"].as_str() else {
            continue;
        };
        if row["enable"] == false
            || id.is_empty()
            || id.encode_utf16().count() >= 200
            || id.chars().any(whitespace)
            || (selected.contains_key(id) && !truthy(&row["frontier"]))
        {
            continue;
        }
        let format = if truthy(&row["format"]) {
            row["format"].as_str().unwrap_or("")
        } else if matches!(id, "qwen4-max" | "minimax-m4" | "minimax-m3.1-flash") {
            "anthropic/messages"
        } else {
            "openai/chat-completions"
        };
        let region = match format {
            "anthropic/messages" => "Messages",
            "openai/chat-completions" => "Chat",
            _ => continue,
        };
        let base = defaults
            .iter()
            .find(|r| r["key"] == id)
            .unwrap_or(&Value::Null);
        let name = [
            &row["i18n"]["display_name"]["en"],
            &base["i18n"]["display_name"]["en"],
        ]
        .into_iter()
        .find(|v| !v.is_null())
        .and_then(Value::as_str)
        .unwrap_or(id);
        let effort = [
            &row["model_params"]["reasoning_effort"],
            &row["thinking_config"]["effort"],
            &base["thinking_config"]["effort"],
        ]
        .into_iter()
        .find(|v| !v.is_null())
        .and_then(Value::as_str)
        .unwrap_or("");
        let vision = if row["is_vl"].is_null() {
            truthy(&base["is_vl"])
        } else {
            truthy(&row["is_vl"])
        };
        let toggle = if row["supports_thinking_toggle"].is_null() {
            Value::Bool(matches!(id, "glm-5.3" | "glm-5.3-flash"))
        } else {
            row["supports_thinking_toggle"].clone()
        };
        let shortcuts: Vec<_> = aliases
            .iter()
            .filter_map(|(k, v)| (v == id).then_some(k))
            .collect();
        let mut model = json!({
            "id":id,"name":name,"format":format,"region":region,"aliases":shortcuts,"effort":effort,
            "toggle":toggle,"context_length":number(&row["max_input_tokens"]).or_else(||number(&base["max_input_tokens"])).unwrap_or(0.),
            "maxOutput":number(&row["max_output_tokens"]).unwrap_or(0.),"credits":price(&row["price_factor"]),
            "vendor":"QwenWork","reasoning":row["is_reasoning"]!=false,"tool_call":row["supports_tools"]!=false
        });
        if vision {
            model["modalities"] = json!({"input":["text","image"]});
        }
        selected.insert(id.to_owned(), model);
    }
    if selected.is_empty() {
        return Err("unsupported");
    }
    Ok(selected.into_iter().map(|(_, model)| model).collect())
}
