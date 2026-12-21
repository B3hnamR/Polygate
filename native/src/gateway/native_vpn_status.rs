//! Hydrates `GET /admin/{warp,psiphon,surfshark}/status` and `GET /admin/pool`
//! config strictly from persisted vault settings (never overwriting saved fields
//! with hardcoded defaults, and never exposing private keys).
#![allow(dead_code)]
use super::native_server::StandaloneState;
use serde_json::{Value, json};
use std::collections::BTreeSet;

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

pub fn warp_status(state: &StandaloneState, settings: &Value) -> Value {
    let cfg = settings.get("warp");
    let st = state.providers.warp.status();
    let running = st.state == super::vpn_supervisor::HelperState::Running;
    let bin = super::native_vpn_live::binary_name("warp");
    let found = super::native_vpn_live::find_binary(bin);
    let installed = found.is_some();
    let helper_path = str_or(
        cfg,
        "helperPath",
        &found
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    json!({
        "engine": "embedded",
        "connected": running,
        "host": "127.0.0.1",
        "state": if running { "connected" } else { "disconnected" },
        "busy": false,
        "port": u64_or(cfg, "port", 40000),
        "helper": { "path": helper_path, "installed": installed, "kind": "usque" },
        "egress": null,
        "tunnels": [],
        "progress": { "percent": 0, "stage": "", "message": "" },
        "lastError": st.last_error.unwrap_or_default(),
        "autoStart": bool_or(cfg, "autoStart", false),
        "pool": u64_or(cfg, "pool", 1),
        "rotateMinutes": u64_or(cfg, "rotateMinutes", 0),
        "platform": std::env::consts::OS,
        "canRotate": installed && running,
        "canSetHelper": false,
        "config": {
            "helperPath": helper_path,
            "endpoint": str_or(cfg, "endpoint", ""),
            "split": str_or(cfg, "split", "auto"),
        },
        "install": {
            "kind": "usque",
            "automatic": false,
            "note": if installed {
                "usque helper detected."
            } else {
                "Native WARP tunnel helper (usque) is not installed."
            },
        },
    })
}

pub fn psiphon_status(state: &StandaloneState, settings: &Value) -> Value {
    let cfg = settings.get("psiphon");
    let st = state.providers.psiphon.status();
    let running = st.state == super::vpn_supervisor::HelperState::Running;
    let found = super::native_vpn_live::find_binary(super::native_vpn_live::binary_name("psiphon"));
    let installed = found.is_some();
    let regions = arr_strings(cfg, "regions");
    let saved_avail = arr_strings(cfg, "available");
    let mut avail_set: BTreeSet<String> = if saved_avail.is_empty() {
        PSIPHON_KNOWN.iter().map(|s| (*s).to_owned()).collect()
    } else {
        saved_avail.into_iter().collect()
    };
    for r in &regions {
        avail_set.insert(r.clone());
    }
    let available: Vec<String> = avail_set.into_iter().collect();
    json!({
        "installed": installed,
        "problem": if installed {
            ""
        } else {
            "Native Psiphon tunnel helper (psiphon-tunnel-core) is not installed."
        },
        "platform": std::env::consts::OS,
        "busy": "",
        "lastError": st.last_error.unwrap_or_default(),
        "running": running,
        "live": usize::from(running),
        "config": {
            "enabled": bool_or(cfg, "enabled", false),
            "autoStart": bool_or(cfg, "autoStart", false),
            "regions": regions,
            "mode": str_or(cfg, "mode", "spread"),
            "pinned": str_or(cfg, "pinned", ""),
            "skip": bool_or(cfg, "skip", true),
            "renew": bool_or(cfg, "renew", false),
        },
        "available": available,
        "updatedAt": u64_or(cfg, "updatedAt", 0),
        "regions": [],
        "spent": 0,
        "route": route_flags(settings, "psiphon"),
    })
}

pub fn surfshark_status(state: &StandaloneState, settings: &Value) -> Value {
    let cfg = settings.get("surfshark");
    let st = state.providers.surfshark.status();
    let running = st.state == super::vpn_supervisor::HelperState::Running;
    let found =
        super::native_vpn_live::find_binary(super::native_vpn_live::binary_name("surfshark"));
    let installed = found.is_some();
    let pub_key = cfg
        .and_then(|c| c.get("publicKey").or_else(|| c.pointer("/keys/publicKey")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let has_keys = !pub_key.is_empty()
        || cfg
            .and_then(|c| c.get("privateKey"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        || cfg
            .and_then(|c| c.get("keys"))
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
    let servers = cfg
        .and_then(|c| c.get("servers"))
        .filter(|v| v.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]));
    json!({
        "installed": installed,
        "problem": if installed {
            ""
        } else {
            "Native Surfshark WireGuard helper (wireproxy) is not installed."
        },
        "platform": std::env::consts::OS,
        "busy": "",
        "lastError": st.last_error.unwrap_or_default(),
        "running": running,
        "live": usize::from(running),
        "keys": { "saved": has_keys, "publicKey": pub_key },
        "config": {
            "enabled": bool_or(cfg, "enabled", false),
            "autoStart": bool_or(cfg, "autoStart", false),
            "regions": arr_strings(cfg, "regions"),
            "mode": str_or(cfg, "mode", "spread"),
            "pinned": str_or(cfg, "pinned", ""),
            "skip": bool_or(cfg, "skip", true),
            "renew": bool_or(cfg, "renew", false),
        },
        "servers": servers,
        "updatedAt": u64_or(cfg, "updatedAt", 0),
        "regions": [],
        "spent": 0,
        "route": route_flags(settings, "surfshark"),
    })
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
