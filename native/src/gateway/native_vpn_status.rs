//! Hydrates `GET /admin/{warp,psiphon,surfshark}/status` and `GET /admin/pool`
//! config strictly from persisted vault settings (never overwriting saved fields
//! with hardcoded defaults, and never exposing private keys).
#![allow(dead_code)]
use super::native_server::StandaloneState;
use serde_json::{Value, json};

const PSIPHON_KNOWN: &[&str] = &[
    "BE", "CA", "CH", "DE", "DK", "ES", "FR", "GB", "IE", "IN", "IT", "JP", "NL", "NO", "PL", "SE",
    "SG", "US",
];

fn bool_or(v: Option<&Value>, k: &str, def: bool) -> bool {
    v.and_then(|o| o.get(k))
        .and_then(Value::as_bool)
        .unwrap_or(def)
}

fn u64_or(v: Option<&Value>, k: &str, def: u64) -> u64 {
    v.and_then(|o| o.get(k))
        .and_then(Value::as_u64)
        .unwrap_or(def)
}

fn str_or(v: Option<&Value>, k: &str, def: &str) -> String {
    v.and_then(|o| o.get(k))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(def)
        .to_owned()
}

fn arr_strings(v: Option<&Value>, k: &str) -> Vec<String> {
    v.and_then(|o| o.get(k))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn route_flags(settings: &Value, route_id: &str) -> Value {
    let active_route = settings
        .get("routeId")
        .and_then(Value::as_str)
        .unwrap_or("direct");
    let found = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        });
    json!({
        "exists": found.is_some(),
        "enabled": found.is_some_and(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(false)),
        "inUse": active_route == route_id,
    })
}

pub fn warp_status(_state: &StandaloneState, settings: &Value) -> Value {
    super::native_warp::status(settings)
}

pub fn psiphon_status(_state: &StandaloneState, settings: &Value) -> Value {
    super::native_psiphon::status(settings)
}

pub fn surfshark_status(_state: &StandaloneState, settings: &Value) -> Value {
    super::native_surfshark::status(settings)
}

pub fn pool_config(settings: &Value) -> Value {
    let p = settings.get("pool");
    json!({
        "mode": str_or(p, "mode", "standby"),
        "deepTest": bool_or(p, "deepTest", false),
        "recheckMinutes": u64_or(p, "recheckMinutes", 15),
        "maxTested": u64_or(p, "maxTested", 50),
        "concurrency": u64_or(p, "concurrency", 8),
        "retries": u64_or(p, "retries", 3),
        "standby": bool_or(p, "standby", false),
        "standbyTarget": u64_or(p, "standbyTarget", 5),
        "apiMaxLatencyMs": u64_or(p, "apiMaxLatencyMs", 2500),
        "apiTimeoutSec": u64_or(p, "apiTimeoutSec", 8),
        "keepWarm": bool_or(p, "keepWarm", false),
    })
}
