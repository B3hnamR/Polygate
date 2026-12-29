//! Operational handlers (`update_servers`, `connect`, `disconnect`, `renew`,
//! `apply_settings`, `status`) split out from `native_surfshark.rs` to stay well
//! under the 1,000-line module ceiling.
use super::native_server::StandaloneState;
use super::native_surfshark::{
    LIST_URLS, ROUTE_ID, cfg_enabled, cfg_mode, cfg_pinned, cfg_regions, cfg_servers, drop_conf,
    find_server, is_valid_id, parse_servers, runtime, start_region, stop_all_sync,
};
use super::native_vpn_common::{
    ensure_managed_route, find_wireproxy, kilo_until_for, now_ms, spent_count_for, spent_until_for,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

pub async fn update_servers(state: &StandaloneState) -> (u16, Value) {
    if let Ok(mut rt) = runtime().lock() {
        if !rt.busy.is_empty() {
            return (
                409,
                json!({ "ok": false, "error": format!("Surfshark is busy ({}). Try again in a moment.", rt.busy) }),
            );
        }
        rt.busy = "updating servers".to_owned();
        rt.last_error.clear();
    }
    let mut last_err = String::new();
    let mut parsed: Vec<Value> = Vec::new();
    for url in LIST_URLS {
        match state
            .backend
            .client
            .get(*url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(doc) => {
                    let list = parse_servers(&doc);
                    if !list.is_empty() {
                        parsed = list;
                        break;
                    }
                    last_err = "the list was empty".to_owned();
                }
                Err(e) => last_err = e.to_string(),
            },
            Ok(resp) => last_err = format!("HTTP {}", resp.status().as_u16()),
            Err(e) => last_err = e.to_string(),
        }
    }
    if let Ok(mut rt) = runtime().lock() {
        rt.busy.clear();
    }
    if parsed.is_empty() {
        let msg = format!(
            "Surfshark's server list could not be read ({last_err}). Check this computer's connection and try again."
        );
        if let Ok(mut rt) = runtime().lock() {
            rt.last_error = msg.clone();
        }
        return (502, json!({ "ok": false, "error": msg }));
    }
    if !store_catalog(&state.backend.state_dir, parsed) {
        return (500, json!({"ok":false,"error":"Could not save Surfshark servers."}));
    }
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub(super) fn store_catalog(root_dir: &std::path::Path, parsed: Vec<Value>) -> bool {
    if parsed.is_empty() { return false; }
    let offered: HashSet<String> = parsed
        .iter()
        .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    if offered.is_empty() { return false; }
    let saved = crate::storage::update_settings(root_dir, |s| {
        let root = s.as_object_mut().ok_or(())?;
        let sf = root.entry("surfshark").or_insert_with(|| json!({}));
        let obj = sf.as_object_mut().ok_or(())?;
        let keep: Vec<String> = obj.get("regions")
            .and_then(Value::as_array).into_iter().flatten()
            .filter_map(Value::as_str)
            .filter(|id| offered.contains(*id))
            .map(str::to_owned).collect();
        let pin = obj.get("pinned").and_then(Value::as_str).unwrap_or("");
        if !offered.contains(pin) {
            obj.insert("pinned".into(), json!(keep.first().cloned().unwrap_or_default()));
        }
        obj.insert("regions".into(), json!(keep));
        obj.insert("servers".into(), Value::Array(parsed));
        obj.insert("updatedAt".into(), json!(now_ms()));
        Ok::<_, ()>(())
    });
    matches!(saved, Ok(Ok(())))
}

pub async fn connect(state: &StandaloneState) -> (u16, Value) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if !cfg_enabled(&settings) {
        return (
            400,
            json!({ "ok": false, "error": "Surfshark is turned off. Turn it on first." }),
        );
    }
    if find_wireproxy().is_none() {
        return (
            503,
            json!({ "ok": false, "installed": false, "error": "The WireGuard client (wireproxy) is not installed in resources/surfshark." }),
        );
    }
    if settings
        .pointer("/surfshark/privateKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return (
            400,
            json!({ "ok": false, "error": "Save your Surfshark key pair first." }),
        );
    }
    let servers = cfg_servers(&settings);
    if servers.is_empty() {
        return (
            400,
            json!({ "ok": false, "error": "Press Update servers first, to load Surfshark's locations." }),
        );
    }
    let regions = cfg_regions(&settings);
    if regions.is_empty() {
        return (
            400,
            json!({ "ok": false, "error": "Choose at least one location." }),
        );
    }
    if let Ok(mut rt) = runtime().lock() {
        if !rt.busy.is_empty() {
            return (
                409,
                json!({ "ok": false, "error": format!("Surfshark is busy ({}). Try again in a moment.", rt.busy) }),
            );
        }
        rt.busy = "connecting".to_owned();
        rt.last_error.clear();
        let unwanted: Vec<String> = rt
            .instances
            .keys()
            .filter(|k| !regions.contains(k))
            .cloned()
            .collect();
        for k in unwanted {
            if let Some(mut inst) = rt.instances.remove(&k)
                && let Some(mut c) = inst.child.take()
            {
                let _ = c.start_kill();
            }
            drop_conf(&state.backend.state_dir, &k);
        }
    }
    let mut first_err: Option<String> = None;
    for r in &regions {
        let already = runtime()
            .lock()
            .ok()
            .is_some_and(|rt| rt.instances.get(r).is_some_and(|i| i.state != "failed"));
        if !already
            && let Err(e) = start_region(&state.backend.state_dir, &settings, r)
            && first_err.is_none()
        {
            first_err = Some(e);
        }
    }
    if let Ok(mut rt) = runtime().lock() {
        rt.busy.clear();
        if let Some(ref e) = first_err {
            rt.last_error = e.clone();
        }
    }
    if let Some(e) = first_err {
        return (502, json!({ "ok": false, "error": e }));
    }
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Surfshark",
        "surfshark://local",
        true,
        false,
    );
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub fn reconnect_all_running(state: &StandaloneState) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let running_regions: Vec<String> = runtime()
        .lock()
        .ok()
        .map(|rt| rt.instances.keys().cloned().collect())
        .unwrap_or_default();
    if running_regions.is_empty() {
        return;
    }
    stop_all_sync(&state.backend.state_dir);
    for r in running_regions {
        let _ = start_region(&state.backend.state_dir, &settings, &r);
    }
}

pub fn disconnect(state: &StandaloneState) -> Value {
    super::surfshark_opencode_pool::stop_sync();
    stop_all_sync(&state.backend.state_dir);
    ensure_managed_route(
        &state.backend.state_dir,
        ROUTE_ID,
        "Surfshark",
        "surfshark://local",
        false,
        true,
    );
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut doc = status(&fresh);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    doc
}

pub async fn renew(state: &StandaloneState, region: &str) -> (u16, Value) {
    let reg = region.trim().to_ascii_lowercase();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let regions = cfg_regions(&settings);
    let target = if reg.is_empty() {
        regions.first().cloned().unwrap_or_default()
    } else {
        reg
    };
    if target.is_empty() || !regions.contains(&target) {
        return (
            400,
            json!({ "ok": false, "error": format!("{target} is not one of the chosen locations") }),
        );
    }
    if !runtime()
        .lock()
        .ok()
        .is_some_and(|rt| rt.instances.contains_key(&target))
    {
        return (
            409,
            json!({ "ok": false, "error": format!("Surfshark {target} is not running. Connect Surfshark first.") }),
        );
    }
    if let Err(e) = start_region(&state.backend.state_dir, &settings, &target) {
        return (502, json!({ "ok": false, "error": e }));
    }
    let mut doc = status(&settings);
    if let Some(o) = doc.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    (200, doc)
}

pub fn apply_settings(state: &StandaloneState, patch: Value) -> (u16, Value) {
    let Some(obj) = patch.as_object() else {
        return (400, json!({ "error": "bad_json" }));
    };
    let mut next_enabled = true;
    let mut next_regions = Vec::new();
    let res = crate::storage::update_settings(&state.backend.state_dir, |s| {
        let root = s.as_object_mut().ok_or("corrupt_settings")?;
        let sf = root.entry("surfshark").or_insert_with(|| json!({}));
        let dst = sf.as_object_mut().ok_or("corrupt_settings")?;
        let offered: HashSet<String> = dst.get("servers")
            .and_then(Value::as_array).into_iter().flatten()
            .filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
        for (k, v) in obj {
            match k.as_str() {
                "mode" => {
                    let m = v.as_str().unwrap_or("");
                    if !matches!(m, "spread" | "single") {
                        return Err("Mode must be spread or single");
                    }
                    dst.insert("mode".into(), json!(m));
                }
                "regions" => {
                    let arr = v.as_array().ok_or("Locations must be a list")?;
                    let mut clean = Vec::new();
                    let mut seen = BTreeSet::new();
                    for item in arr {
                        let lo = item.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        if !is_valid_id(&lo) {
                            return Err("Invalid Surfshark location");
                        }
                        if !offered.is_empty() && !offered.contains(&lo) {
                            return Err("A chosen location is no longer in Surfshark's server list. Remove it or update servers.");
                        }
                        if seen.insert(lo.clone()) {
                            clean.push(lo);
                        }
                    }
                    dst.insert("regions".into(), json!(clean));
                }
                "pinned" => {
                    let p = v.as_str().unwrap_or("").trim().to_ascii_lowercase();
                    if !p.is_empty() && !is_valid_id(&p) {
                        return Err("Invalid pinned Surfshark location");
                    }
                    dst.insert("pinned".into(), json!(p));
                }
                "enabled" | "autoStart" | "skip" | "renew" => {
                    dst.insert(k.clone(), json!(v.as_bool().unwrap_or(false)));
                }
                _ => {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        next_enabled = dst.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        next_regions = dst
            .get("regions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if dst.get("mode").and_then(Value::as_str) == Some("single") {
            let p = dst
                .get("pinned")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !next_regions.contains(&p) {
                dst.insert(
                    "pinned".into(),
                    json!(next_regions.first().cloned().unwrap_or_default()),
                );
            }
        }
        Ok::<_, &'static str>(())
    });
    match res {
        Ok(Ok(())) => {
            let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            if !next_enabled {
                super::surfshark_opencode_pool::stop_sync();
                stop_all_sync(&state.backend.state_dir);
                ensure_managed_route(
                    &state.backend.state_dir,
                    ROUTE_ID,
                    "Surfshark",
                    "surfshark://local",
                    false,
                    true,
                );
            } else {
                let running_any = runtime()
                    .lock()
                    .ok()
                    .is_some_and(|rt| !rt.instances.is_empty());
                if running_any {
                    let unwanted: Vec<String> = runtime()
                        .lock()
                        .ok()
                        .map(|rt| {
                            rt.instances
                                .keys()
                                .filter(|k| !next_regions.contains(k))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    for k in unwanted {
                        if let Ok(mut rt) = runtime().lock()
                            && let Some(mut inst) = rt.instances.remove(&k)
                            && let Some(mut c) = inst.child.take()
                        {
                            let _ = c.start_kill();
                        }
                        drop_conf(&state.backend.state_dir, &k);
                    }
                    // Live-add newly chosen regions while already connected.
                    for r in &next_regions {
                        let exists = runtime()
                            .lock()
                            .ok()
                            .is_some_and(|rt| rt.instances.contains_key(r));
                        if !exists {
                            let _ = start_region(&state.backend.state_dir, &fresh, r);
                        }
                    }
                    if next_regions.is_empty() {
                        ensure_managed_route(
                            &state.backend.state_dir,
                            ROUTE_ID,
                            "Surfshark",
                            "surfshark://local",
                            false,
                            true,
                        );
                    }
                }
            }
            let mut doc = status(&fresh);
            if let Some(o) = doc.as_object_mut() {
                o.insert("ok".into(), json!(true));
            }
            (200, doc)
        }
        Ok(Err(e)) => (400, json!({ "error": e })),
        Err(_) => (500, json!({ "error": "save_failed" })),
    }
}

pub fn status(settings: &Value) -> Value {
    let installed = find_wireproxy().is_some();
    let cfg = settings.get("surfshark");
    let servers = cfg_servers(settings);
    let regions = cfg_regions(settings);
    let pub_key = cfg
        .and_then(|c| c.get("publicKey").or_else(|| c.pointer("/keys/publicKey")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let has_keys = !pub_key.is_empty()
        || cfg
            .and_then(|c| c.get("privateKey"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
    let now = now_ms();

    let (running, live, busy, last_error, region_rows) = runtime()
        .lock()
        .map(|rt| {
            let live = rt.instances.values().filter(|i| i.state == "ready").count();
            let rows: Vec<Value> = regions
                .iter()
                .map(|r| {
                    let s = find_server(&servers, r);
                    let country = s
                        .and_then(|x| x.get("country").and_then(Value::as_str))
                        .unwrap_or(r);
                    let loc = s
                        .and_then(|x| x.get("location").and_then(Value::as_str))
                        .unwrap_or("");
                    if let Some(i) = rt.instances.get(r) {
                        json!({
                            "region": r,
                            "country": country,
                            "location": loc,
                            "state": i.state,
                            "port": i.port,
                            "exitIp": i.exit_ip,
                            "since": i.ready_at,
                            "usedUpUntil": spent_until_for(settings, "surfshark", &i.exit_ip, now),
                            "kiloUntil": kilo_until_for(settings, "surfshark", &i.exit_ip, now),
                            "checking": "",
                            "error": if i.state == "failed" { i.error.as_str() } else { "" },
                        })
                    } else {
                        json!({
                            "region": r,
                            "country": country,
                            "location": loc,
                            "state": "stopped",
                            "port": 0,
                            "exitIp": "",
                            "since": 0,
                            "usedUpUntil": 0,
                            "kiloUntil": 0,
                            "checking": "",
                            "error": "",
                        })
                    }
                })
                .collect();
            (
                !rt.instances.is_empty(),
                live,
                rt.busy.clone(),
                rt.last_error.clone(),
                rows,
            )
        })
        .unwrap_or_default();

    let public_servers: Vec<Value> = servers
        .iter()
        .map(|s| {
            json!({
                "id": s.get("id").cloned().unwrap_or(json!("")),
                "country": s.get("country").cloned().unwrap_or(json!("")),
                "countryCode": s.get("countryCode").cloned().unwrap_or(json!("")),
                "location": s.get("location").cloned().unwrap_or(json!("")),
                "load": s.get("load").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();

    let route = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(ROUTE_ID))
        });
    let active_route = settings
        .get("routeId")
        .and_then(Value::as_str)
        .unwrap_or("direct");

    // A restored route can be configured before this machine has any tunnel.
    let connected = live > 0 || super::surfshark_opencode_pool::live_count() > 0;
    let selected_idle = active_route == ROUTE_ID && !connected && !running && cfg_enabled(settings);
    let last_error = if selected_idle && last_error.is_empty() && !has_keys {
        "Save your Surfshark key pair first.".to_owned()
    } else {
        last_error
    };
    json!({
        "installed": installed,
        "problem": if installed {
            ""
        } else {
            "The WireGuard client (wireproxy) is not installed in resources/surfshark."
        },
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "busy": busy,
        "lastError": last_error,
        "running": running,
        "live": live,
        "keys": { "saved": has_keys, "publicKey": pub_key },
        "config": {
            "enabled": cfg_enabled(settings),
            "autoStart": cfg.and_then(|c| c.get("autoStart")).and_then(Value::as_bool).unwrap_or(false),
            "regions": regions,
            "mode": cfg_mode(settings),
            "pinned": cfg_pinned(settings),
            "skip": cfg.and_then(|c| c.get("skip")).and_then(Value::as_bool).unwrap_or(true),
            "renew": cfg.and_then(|c| c.get("renew")).and_then(Value::as_bool).unwrap_or(true),
        },
        "servers": public_servers,
        "updatedAt": cfg.and_then(|c| c.get("updatedAt")).and_then(Value::as_u64).unwrap_or(0),
        "regions": region_rows,
        "spent": spent_count_for(settings, "surfshark", now),
        "autoPool": super::surfshark_opencode_pool::header_summary(),
        "route": {
            "exists": route.is_some(),
            "enabled": connected && route.is_some_and(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(false)),
            "inUse": active_route == ROUTE_ID,
        },
    })
}
