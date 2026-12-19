//! Freebuff wire tool-argument normalization and translation between client and official shapes.
use serde_json::{Map, Number, Value};

pub(super) fn norm_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub(super) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub(super) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

pub(super) fn truncate_utf16(value: &str, max_units: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

pub(super) fn tool_name_of(tool: Option<&Value>) -> String {
    tool.and_then(|t| t.get("function"))
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub(super) fn tool_props(tool: Option<&Value>) -> Vec<String> {
    tool.and_then(|t| t.get("function"))
        .and_then(|f| f.get("parameters"))
        .and_then(|p| p.get("properties"))
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

pub(super) fn nested_item_props(tool: Option<&Value>, array_key: &str) -> Vec<String> {
    tool.and_then(|t| t.get("function"))
        .and_then(|f| f.get("parameters"))
        .and_then(|p| p.get("properties"))
        .and_then(|p| p.get(array_key))
        .and_then(|k| k.get("items"))
        .and_then(|i| i.get("properties"))
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

pub(super) fn tool_supports_bulk_edit(tool: Option<&Value>) -> bool {
    let props = tool_props(tool);
    props.iter().any(|k| k == "replacements" || k == "edits")
}

pub(super) fn pick_value<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(v) = obj.get(*key)
            && !v.is_null()
        {
            return Some(v);
        }
    }
    None
}

pub(super) fn choose_key<'a>(props: &[String], candidates: &[&'a str]) -> Option<&'a str> {
    if props.is_empty() {
        return candidates.first().copied();
    }
    candidates
        .iter()
        .copied()
        .find(|cand| props.iter().any(|p| p == cand))
}

pub(super) fn set_client_value(
    out: &mut Map<String, Value>,
    props: &[String],
    candidates: &[&str],
    value: Value,
) {
    if value.is_null() {
        return;
    }
    if let Some(key) = choose_key(props, candidates) {
        out.insert(key.to_owned(), value);
    }
}

pub(super) fn string_array(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_string())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn js_round_to_value(value: f64) -> Value {
    let rounded = (value + 0.5).floor();
    if rounded.is_finite()
        && rounded >= i64::MIN as f64
        && rounded <= i64::MAX as f64
        && rounded.fract() == 0.0
    {
        Value::Number(Number::from(rounded as i64))
    } else {
        Number::from_f64(rounded).map_or(Value::Null, Value::Number)
    }
}

pub(super) fn number_value_if_whole(value: f64) -> Value {
    if value.is_finite()
        && value >= i64::MIN as f64
        && value <= i64::MAX as f64
        && value.fract() == 0.0
    {
        Value::Number(Number::from(value as i64))
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

pub(super) fn normalize_replacements(raw: Option<&Value>) -> Vec<Value> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let old_string = pick_value(
            obj,
            &[
                "oldString",
                "old_string",
                "old_str",
                "oldText",
                "search",
                "find",
                "target",
            ],
        )
        .and_then(Value::as_str);
        let new_string = pick_value(
            obj,
            &[
                "newString",
                "new_string",
                "new_str",
                "newText",
                "replace",
                "replacement",
            ],
        )
        .and_then(Value::as_str);
        let (Some(old_string), Some(new_string)) = (old_string, new_string) else {
            continue;
        };
        let allow_multiple = obj
            .get("allowMultiple")
            .filter(|v| !v.is_null())
            .or_else(|| obj.get("replace_all").filter(|v| !v.is_null()))
            .or_else(|| obj.get("replaceAll").filter(|v| !v.is_null()))
            .is_some_and(js_truthy);
        let mut entry = Map::new();
        entry.insert("oldString".to_owned(), Value::String(old_string.to_owned()));
        entry.insert("newString".to_owned(), Value::String(new_string.to_owned()));
        if allow_multiple {
            entry.insert("allowMultiple".to_owned(), Value::Bool(true));
        }
        out.push(Value::Object(entry));
    }
    out
}
