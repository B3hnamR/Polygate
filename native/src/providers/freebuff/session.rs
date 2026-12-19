//! Interpret session state without receiving account keys or session IDs.
use super::trim;
use serde_json::{Value, json};

fn pick<'a>(src: &'a Value, a: &str, b: &str) -> &'a Value {
    src.get(a).filter(|v| !v.is_null()).unwrap_or(&src[b])
}

fn delay(value: &Value, ceiling: u64) -> f64 {
    let wait = match value {
        Value::String(s) => trim(s).parse::<f64>().ok(),
        Value::Bool(true) => Some(1.),
        _ => value.as_f64(),
    };
    wait.filter(|v| *v != 0. && !v.is_nan())
        .unwrap_or(5000.)
        .clamp(1000., ceiling.max(1000) as f64)
}

pub(super) fn project(row: &Value, model: &str, now: i64, ceiling: u64) -> Value {
    let status = row["status"]
        .as_str()
        .map(trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("none")
        .to_lowercase();
    let mut next = json!({
        "status":status,
        "model":row["model"].as_str().unwrap_or(model),
        "clearInstance":matches!(status.as_str(),"ended"|"superseded")
    });
    if status == "queued" {
        let position = row["position"].as_f64();
        let depth = pick(row, "queue_depth", "queueDepth").as_f64().or(position);
        if let Some(n) = position {
            next["position"] = json!(n)
        }
        if let Some(n) = depth {
            next["queueDepth"] = json!(n)
        }
        let ms = delay(pick(row, "estimated_wait_ms", "estimatedWaitMs"), ceiling);
        next["pollAfterMs"] = json!(now as f64 + ms);
    } else if status == "active" {
        let expires = pick(row, "expires_at", "expiresAt");
        if expires.is_string() {
            next["expiry"] = expires.clone()
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_delay_is_bounded_and_instance_ids_never_return() {
        let next = project(
            &json!({"status":" Queued ","position":2,"estimated_wait_ms":-3,"instanceId":"ignored"}),
            "demo",
            100,
            5000,
        );
        assert_eq!(next["queueDepth"].as_f64(), Some(2.));
        assert_eq!(next["pollAfterMs"].as_f64(), Some(1100.));
        assert!(next.get("instanceId").is_none());
        assert_eq!(delay(&json!("30000"), 5000), 5000.);
    }
}
