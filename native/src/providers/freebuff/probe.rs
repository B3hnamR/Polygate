//! Project sanitized Freebuff account probe snapshots without credentials or session IDs.
use super::{economy, session, trim};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub(super) enum Request {
    Cookie {
        now: i64,
        previous: Value,
        freebucks: Value,
        subscription: Value,
        #[serde(default)]
        status: Value,
        #[serde(rename = "accessTier", default)]
        access_tier: Value,
        #[serde(rename = "countryCode", default)]
        country_code: Value,
        #[serde(rename = "countryBlocked", default)]
        country_blocked: bool,
    },
    Bearer {
        now: i64,
        previous: Value,
        freebucks: Value,
        subscription: Value,
        #[serde(default)]
        status: Value,
        #[serde(rename = "expiresAt", default)]
        expires_at: Value,
        #[serde(rename = "accessTier", default)]
        access_tier: Value,
        #[serde(rename = "countryCode", default)]
        country_code: Value,
        #[serde(default)]
        streak: Value,
        #[serde(rename = "cloudTurns", default)]
        cloud_turns: Value,
    },
}

fn copy_string(patch: &mut Value, key: &str, value: &Value) {
    if value.is_string() {
        patch[key] = value.clone();
    }
}

fn build_streak(src: &Value, now: i64) -> Option<Value> {
    if !src.is_object() || !src["streak"].is_number() {
        return None;
    }
    let today_credited = match src.get("todayCredited") {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::Null,
    };
    let daily_bonus = match src.get("freebucksDailyBonus") {
        Some(v) if !v.is_null() => v.clone(),
        _ => Value::Null,
    };
    let mut out = json!({
        "streak": src["streak"],
        "todayUsed": crate::provider_bridge::truthy(&src["todayUsed"]),
        "todayCredited": today_credited,
        "freebucksDailyBonus": daily_bonus,
        "checkedAt": now,
    });
    copy_string(&mut out, "nextResetAt", &src["nextResetAt"]);
    copy_string(&mut out, "timeZone", &src["timeZone"]);
    Some(out)
}

fn build_cloud_turns(src: &Value, now: i64) -> Option<Value> {
    let enabled = src.get("cloudTurns")?.as_bool()?;
    let arm = src
        .get("arm")
        .filter(|v| v.is_string())
        .cloned()
        .unwrap_or(Value::Null);
    Some(json!({
        "enabled": enabled,
        "arm": arm,
        "checkedAt": now,
    }))
}

fn is_blocked_status(normalized: &str) -> bool {
    matches!(normalized, "disabled" | "country_blocked" | "banned")
}

pub(super) fn project(req: Request) -> Value {
    match req {
        Request::Cookie {
            now,
            previous,
            freebucks,
            subscription,
            status,
            access_tier,
            country_code,
            country_blocked,
        } => {
            let mut patch = economy::updates(previous, &freebucks, &subscription);
            let session_status = status.as_str().unwrap_or("ok");
            patch["sessionStatus"] = json!(session_status);
            copy_string(&mut patch, "accessTier", &access_tier);
            copy_string(&mut patch, "countryCode", &country_code);
            let account_status = if country_blocked { "error" } else { "ok" };
            patch["status"] = json!(account_status);
            patch["checkedAt"] = json!(now);
            json!({
                "ok": !country_blocked,
                "status": account_status,
                "errorKind": if country_blocked { json!("country_blocked") } else { Value::Null },
                "blockedReason": if country_blocked { json!("country_blocked") } else { Value::Null },
                "patch": patch,
            })
        }
        Request::Bearer {
            now,
            previous,
            freebucks,
            subscription,
            status,
            expires_at,
            access_tier,
            country_code,
            streak,
            cloud_turns,
        } => {
            let mut patch = economy::updates(previous, &freebucks, &subscription);
            let raw_status = status.as_str().unwrap_or("");
            patch["sessionStatus"] = json!(raw_status);
            copy_string(&mut patch, "expiresAt", &expires_at);
            copy_string(&mut patch, "accessTier", &access_tier);
            copy_string(&mut patch, "countryCode", &country_code);
            if let Some(s) = build_streak(&streak, now) {
                patch["streak"] = s;
            }
            if let Some(c) = build_cloud_turns(&cloud_turns, now) {
                patch["cloudTurns"] = c;
            }
            let session_view = session::project(
                &json!({ "status": raw_status, "expiresAt": expires_at }),
                "",
                now,
                5000,
            );
            let normalized = session_view["status"].as_str().map(trim).unwrap_or("none");
            let bad = is_blocked_status(normalized);
            let account_status = if bad { "error" } else { "ok" };
            patch["status"] = json!(account_status);
            patch["checkedAt"] = json!(now);
            json!({
                "ok": !bad,
                "status": account_status,
                "errorKind": if bad { json!("session_blocked") } else { Value::Null },
                "blockedReason": if bad { json!(normalized) } else { Value::Null },
                "patch": patch,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_probe_marks_country_block_and_preserves_economy() {
        let out = project(Request::Cookie {
            now: 1234,
            previous: json!({"wallet":{"balance":5},"prices":{"a":1}}),
            freebucks: json!({"daily":{"limit":10,"spent":2}}),
            subscription: Value::Null,
            status: json!("active"),
            access_tier: json!("free"),
            country_code: json!("ZZ"),
            country_blocked: true,
        });
        assert_eq!(out["ok"], false);
        assert_eq!(out["status"], "error");
        assert_eq!(out["errorKind"], "country_blocked");
        assert_eq!(out["patch"]["dailyRemaining"], json!(8.0));
        assert_eq!(out["patch"]["freebucks"]["wallet"]["balance"], json!(5));
        assert_eq!(out["patch"]["sessionStatus"], "active");
        assert_eq!(out["patch"]["checkedAt"], 1234);
    }

    #[test]
    fn bearer_probe_classifies_blocked_status_and_validates_extras() {
        let out = project(Request::Bearer {
            now: 5000,
            previous: Value::Null,
            freebucks: json!({"balance":0}),
            subscription: json!({"status":"active","tierId":"pro"}),
            status: json!(" Country_Blocked "),
            expires_at: json!("2020-01-01T00:00:00Z"),
            access_tier: json!("plus"),
            country_code: Value::Null,
            streak: json!({"streak":3,"todayUsed":1,"nextResetAt":"2026-12-21T00:00:00Z"}),
            cloud_turns: json!({"cloudTurns":true,"arm":"control"}),
        });
        assert_eq!(out["ok"], false);
        assert_eq!(out["errorKind"], "session_blocked");
        assert_eq!(out["blockedReason"], "country_blocked");
        assert_eq!(out["patch"]["sessionStatus"], " Country_Blocked ");
        assert_eq!(out["patch"]["expiresAt"], "2020-01-01T00:00:00Z");
        assert_eq!(out["patch"]["freebucksBalance"], 0);
        assert_eq!(out["patch"]["streak"]["todayUsed"], true);
        assert_eq!(out["patch"]["streak"]["todayCredited"], Value::Null);
        assert_eq!(out["patch"]["cloudTurns"]["enabled"], true);
        assert_eq!(out["patch"]["cloudTurns"]["arm"], "control");
    }

    #[test]
    fn bearer_probe_ignores_malformed_streak_and_cloud_turns() {
        let out = project(Request::Bearer {
            now: 7000,
            previous: Value::Null,
            freebucks: Value::Null,
            subscription: Value::Null,
            status: Value::Null,
            expires_at: json!(42),
            access_tier: Value::Null,
            country_code: Value::Null,
            streak: json!({"streak":"3"}),
            cloud_turns: json!({"cloudTurns":"yes"}),
        });
        assert_eq!(out["ok"], true);
        assert_eq!(out["patch"]["sessionStatus"], "");
        assert!(out["patch"].get("expiresAt").is_none());
        assert!(out["patch"].get("streak").is_none());
        assert!(out["patch"].get("cloudTurns").is_none());
    }
}
