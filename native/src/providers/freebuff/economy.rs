//! Normalize just the subscription and wallet fields returned by a provider.
//! Missing sections preserve the matching part of the last known snapshot.
use crate::provider_bridge::truthy;
use serde_json::{Value, json};

fn number(value: &Value) -> f64 {
    match value {
        Value::Bool(true) => 1.,
        Value::String(s) => super::trim(s)
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .unwrap_or_default(),
        v => v.as_f64().unwrap_or_default(),
    }
}

fn copy(out: &mut Value, input: &Value, keys: &[&str], accept: fn(&Value) -> bool) {
    for &key in keys {
        if accept(&input[key]) {
            out[key] = input[key].clone()
        }
    }
}

fn subscription(src: &Value) -> Value {
    let tier = if truthy(&src["tier"]) {
        &src["tier"]
    } else {
        &src["currentTier"]
    };
    let active = if src["active"].is_null() {
        src["status"] == "active" || truthy(&tier["id"])
    } else {
        truthy(&src["active"])
    };
    let mut result = json!({"active":active});
    for (field, key) in [("tierId", "id"), ("displayName", "displayName")] {
        if let Some(s) = src[field].as_str().or_else(|| tier[key].as_str()) {
            result[field] = json!(s)
        }
    }
    copy(&mut result, src, &["usage"], Value::is_object);
    result
}

fn daily(src: &Value, patch: &mut Value) -> Value {
    let limit = number(&src["limit"]);
    let spent = number(&src["spent"]);
    let remaining = src["remaining"]
        .as_f64()
        .unwrap_or_else(|| (limit - spent).max(0.));
    let mut result = json!({"limit":limit,"spent":spent,"remaining":remaining});
    copy(&mut result, src, &["streakBonus"], Value::is_number);
    copy(&mut result, src, &["resetAt", "note"], Value::is_string);
    copy(&mut result, src, &["openHours"], Value::is_array);
    patch["dailyRemaining"] = json!(remaining);
    patch["dailyLimit"] = json!(limit);
    if src["resetAt"].is_string() {
        patch["dailyResetAt"] = src["resetAt"].clone()
    }
    result
}

pub(super) fn updates(mut previous: Value, fb: &Value, sub: &Value) -> Value {
    let mut patch = json!({});
    if sub.is_object() {
        patch["subscription"] = subscription(sub)
    }
    if !fb.is_object() {
        return patch;
    }
    if !previous.is_object() {
        previous = json!({})
    }
    if fb["daily"].is_object() {
        previous["daily"] = daily(&fb["daily"], &mut patch)
    }
    let wallet = &fb["wallet"];
    if wallet["balance"].is_number() {
        let mut next = json!({});
        copy(
            &mut next,
            wallet,
            &["balance", "monthlyBonus"],
            Value::is_number,
        );
        copy(&mut next, wallet, &["monthlyUsage"], Value::is_object);
        copy(&mut next, wallet, &["nextBonusAt"], Value::is_string);
        patch["freebucksBalance"] = wallet["balance"].clone();
        previous["wallet"] = next;
    } else if fb["balance"].is_number() {
        if !previous["wallet"].is_object() {
            previous["wallet"] = json!({})
        }
        previous["wallet"]["balance"] = fb["balance"].clone();
        patch["freebucksBalance"] = fb["balance"].clone();
    }
    let monthly = &fb["monthlyAllowance"];
    if monthly.is_object() {
        let mut result = json!({});
        for key in ["limitUsd", "spentUsd", "remainingUsd"] {
            result[key] = json!(number(&monthly[key]))
        }
        copy(&mut result, monthly, &["resetAt"], Value::is_string);
        previous["monthlyAllowance"] = result;
    }
    copy(&mut previous, fb, &["prices"], Value::is_object);
    copy(&mut previous, fb, &["refunds"], Value::is_array);
    patch["freebucks"] = previous;
    patch
}
