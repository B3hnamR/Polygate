//! Normalize server-driven catalogs. Only documented fields enter the model cache.
use crate::provider_bridge::truthy;
use serde_json::{Value, json};

fn copy_strings(out: &mut Value, source: &Value, keys: &[&str]) {
    for &key in keys {
        if source[key].is_string() {
            out[key] = source[key].clone();
        }
    }
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn badges(row: &Value) -> Vec<Value> {
    row["badges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            let mut badge = json!({"kind":b["kind"].as_str()?,"label":b["label"].as_str()?});
            copy_strings(&mut badge, b, &["tooltip", "tone"]);
            if b["besideName"].is_boolean() {
                badge["besideName"] = b["besideName"].clone();
            }
            Some(badge)
        })
        .collect()
}

fn model(row: &Value, order: usize) -> Option<Value> {
    if ["key", "handle", "displayName"]
        .iter()
        .any(|key| text(row, key).is_empty())
    {
        return None;
    }
    let mut out = json!({
        "key":row["key"],"handle":row["handle"],"displayName":row["displayName"],
        "tagline":text(row,"tagline"),"badges":badges(row),
        "multimodal":truthy(&row["multimodal"]),"premium":truthy(&row["premium"]),
        "dataUse":if row["dataUse"]=="training"{"training"}else{"service"},
        "access":if row["access"]=="locked"{"locked"}else{"open"},
        "sortOrder":order,
    });
    copy_strings(
        &mut out,
        row,
        &["warning", "lockedLabel", "defaultEffort", "reasoningEffort"],
    );
    for key in ["efforts", "legacyDigests", "replacesKeys"] {
        if let Some(values) = row[key].as_array() {
            out[key] = Value::Array(values.iter().filter(|v| v.is_string()).cloned().collect());
        }
    }
    for key in ["opensAt", "sortOrder"] {
        if row[key].is_number() {
            out[key] = row[key].clone();
        }
    }
    if row["contextWindow"].as_f64().is_some_and(|v| v > 0.0) {
        out["contextWindow"] = row["contextWindow"].clone();
    }
    for key in ["compaction", "placement"] {
        if row[key].is_object() || row[key].is_array() {
            out[key] = row[key].clone();
        }
    }
    Some(out)
}

fn ladder(input: &Value) -> Option<Value> {
    let stops: Vec<Value> = input["stops"]
        .as_array()?
        .iter()
        .filter_map(|s| {
            let state = match text(s, "state") {
                "closed" => "closed",
                "paid" => "paid",
                _ => "open",
            };
            let mut stop = json!({"stop":s["stop"].as_str()?,"label":s["label"].as_str()?,
            "tooltip":text(s,"tooltip"),"state":state});
            copy_strings(&mut stop, s, &["rowKey", "effort"]);
            Some(stop)
        })
        .collect();
    Some(
        json!({"stops":stops,"top":text(input,"top"),"newTab":text(input,"newTab"),"resetsAt":text(input,"resetsAt")}),
    )
}

pub(super) fn available(row: &Value, now: i64) -> bool {
    row["opensAt"].as_f64().is_none_or(|t| t <= now as f64)
}

pub(super) fn parse(raw: &str, now: i64) -> Option<Value> {
    let input: Value = serde_json::from_str(raw).ok()?;
    if input["protocol"].as_f64() != Some(1.0)
        || !input["issuedAt"].is_number()
        || !input["refreshAt"].is_number()
    {
        return None;
    }
    let mut rows = Vec::new();
    for row in input["rows"].as_array()? {
        if let Some(value) = model(row, rows.len()) {
            rows.push(value);
        }
    }
    if !rows.iter().any(|r| available(r, now)) {
        return None;
    }
    let mut result = json!({"protocol":1,"version":input["version"].as_str()?,
        "issuedAt":input["issuedAt"],"refreshAt":input["refreshAt"],
        "plansUrl":input["plansUrl"].as_str().unwrap_or("https://freebuff.com/plans")});
    result["rows"] = Value::Array(rows);
    copy_strings(
        &mut result,
        &input,
        &["recommendedKey", "fallbackKey", "fetchId"],
    );
    if input["sections"].is_array() {
        result["sections"] = input["sections"].clone();
    }
    if let Some(value) = ladder(&input["costLadder"]) {
        result["costLadder"] = value;
    }
    Some(result)
}
