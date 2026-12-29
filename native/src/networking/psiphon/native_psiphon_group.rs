//! Exit-group selection, per-IP spent/Kilo tracking, auto-renew, and status projection
//! for `native_psiphon` (split out to keep `native_psiphon.rs` well under 1,000 lines).
#[cfg(test)]
use super::native_psiphon::PsiphonInst;
use super::native_psiphon::{
    PSIPHON_KNOWN, ROUTE_ID, cfg_enabled, cfg_mode, cfg_pinned, cfg_regions,
    is_valid_region, runtime, start_region,
};
use super::native_vpn_common::{
    ExitScope, GroupExitPick, clear_scope_mark, find_psiphon_bundle, is_ip_blocked,
    kilo_until_for, mark_kilo_limited, mark_spent, now_ms, spent_count_for, spent_until_for,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::time::Duration;

pub fn skips(settings: &Value) -> bool {
    settings
        .pointer("/psiphon/skip")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn wanted_regions(settings: &Value) -> Vec<String> {
    let regions = cfg_regions(settings);
    if cfg_mode(settings) == "single" {
        let p = cfg_pinned(settings);
        let target = if !p.is_empty() {
            p
        } else {
            regions.first().cloned().unwrap_or_default()
        };
        if target.is_empty() {
            Vec::new()
        } else {
            vec![target]
        }
    } else {
        regions
    }
}

// OpenCode automation and manual regions have independent processes and limits.
fn uses_pool(scope: ExitScope) -> bool {
    scope == ExitScope::OpenCode && super::psiphon_opencode_pool::is_active()
}

pub fn pick_exit(
    settings: &Value,
    tried: &HashSet<String>,
    scope: ExitScope,
) -> Option<GroupExitPick> {
    #[cfg(test)]
    if let Ok(rt) = runtime().lock()
        && let Some(p) = rt.test_port
    {
        return (!tried.contains("test")).then(|| GroupExitPick {
            region: "test".to_owned(),
            port: p,
            exit_ip: String::new(),
        });
    }
    if uses_pool(scope) {
        return super::psiphon_opencode_pool::pick_exit(tried, scope);
    }
    let mut rt = runtime().lock().ok()?;
    if !cfg_enabled(settings) {
        return None;
    }
    let wanted = wanted_regions(settings);
    let skip_spent = skips(settings);
    let now = now_ms();
    let ready: Vec<GroupExitPick> = wanted
        .iter()
        .filter(|r| !tried.contains(*r))
        .filter_map(|r| {
            let i = rt.instances.get(r)?;
            if i.state != "ready" || i.port == 0 {
                return None;
            }
            if is_ip_blocked(settings, ROUTE_ID, &i.exit_ip, scope, skip_spent, now) {
                return None;
            }
            Some(GroupExitPick {
                region: i.region.clone(),
                port: i.port,
                exit_ip: i.exit_ip.clone(),
            })
        })
        .collect();
    if ready.is_empty() {
        return None;
    }
    if cfg_mode(settings) == "single" {
        return Some(ready[0].clone());
    }
    let idx = rt.rr;
    rt.rr = rt.rr.wrapping_add(1);
    Some(ready[idx % ready.len()].clone())
}

pub fn live_count() -> usize {
    live_count_for(ExitScope::OpenCode)
}

pub fn live_count_for(scope: ExitScope) -> usize {
    if uses_pool(scope) {
        return super::psiphon_opencode_pool::live_count();
    }
    runtime().lock().ok().map_or(0, |rt| {
        rt.instances
            .values()
            .filter(|i| i.state == "ready" && i.port > 0)
            .count()
    })
}

pub fn ready_count(settings: &Value, scope: ExitScope) -> usize {
    #[cfg(test)]
    if let Ok(rt) = runtime().lock()
        && rt.test_port.is_some()
    {
        return 1;
    }
    if uses_pool(scope) {
        return super::psiphon_opencode_pool::ready_count(scope);
    }
    let Ok(rt) = runtime().lock() else {
        return 0;
    };
    if !cfg_enabled(settings) {
        return 0;
    }
    let wanted = wanted_regions(settings);
    let skip_spent = skips(settings);
    let now = now_ms();
    wanted
        .iter()
        .filter(|r| {
            rt.instances.get(*r).is_some_and(|i| {
                i.state == "ready"
                    && i.port > 0
                    && !is_ip_blocked(settings, ROUTE_ID, &i.exit_ip, scope, skip_spent, now)
            })
        })
        .count()
}

pub fn unavailable_reason(settings: &Value, scope: ExitScope) -> String {
    if uses_pool(scope) {
        return super::psiphon_opencode_pool::unavailable_reason();
    }
    if !cfg_enabled(settings) {
        return "Psiphon is turned off. Turn it on under Routing → Psiphon.".to_owned();
    }
    let Ok(rt) = runtime().lock() else {
        return "Psiphon is unavailable right now.".to_owned();
    };
    if rt.instances.is_empty() {
        return "Psiphon is not connected. Connect it under Routing → Psiphon.".to_owned();
    }
    let wanted = wanted_regions(settings);
    let limit = if scope == ExitScope::Kilo {
        "Kilo's free limit"
    } else {
        "its OpenCode Free allowance"
    };
    if cfg_mode(settings) == "single" {
        let id = wanted.first().map(String::as_str).unwrap_or("");
        let connected = rt.instances.get(id).is_some_and(|i| i.state == "ready");
        let why = if connected {
            format!("its exit has reached {limit}")
        } else {
            "it is not connected".to_owned()
        };
        return format!(
            "Psiphon {id} can't take this request: {why}. Choose another region, or let Psiphon take turns."
        );
    }
    let ready_any = wanted
        .iter()
        .any(|r| rt.instances.get(r).is_some_and(|i| i.state == "ready"));
    if !ready_any {
        let mut states: Vec<String> = rt
            .instances
            .values()
            .map(|i| format!("{}: {}", i.region, i.state))
            .collect();
        states.sort();
        return format!(
            "No Psiphon region is connected yet ({}).",
            states.join(", ")
        );
    }
    let renew_on = settings
        .pointer("/psiphon/renew")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let tail = if renew_on {
        "Polygate is getting new addresses for them."
    } else {
        "Turn on \"Get a new address when one is used up\" to have Polygate try others."
    };
    format!("Every connected Psiphon exit has reached {limit}. {tail}")
}

pub fn record_ok(state_dir: &Path, region: &str, scope: ExitScope) {
    if uses_pool(scope) {
        super::psiphon_opencode_pool::record_ok(region);
        return;
    }
    let ip = runtime()
        .lock()
        .ok()
        .and_then(|mut rt| {
            let inst = rt.instances.get_mut(region)?;
            inst.failures = 0;
            Some(inst.exit_ip.clone())
        })
        .unwrap_or_default();
    if !ip.is_empty() {
        clear_scope_mark(state_dir, ROUTE_ID, &ip, scope);
    }
}

pub fn record_spent(
    state_dir: &Path,
    settings: &Value,
    region: &str,
    scope: ExitScope,
    ttl_ms: u64,
    now: u64,
) {
    if uses_pool(scope) {
        super::psiphon_opencode_pool::record_spent(state_dir, region, ttl_ms, now);
        return;
    }
    let (ip, epoch, should_renew) = {
        let Ok(mut rt) = runtime().lock() else {
            return;
        };
        let epoch = rt.epoch;
        let Some(inst) = rt.instances.get_mut(region) else {
            return;
        };
        let ip = inst.exit_ip.clone();
        let renew_on = settings
            .pointer("/psiphon/renew")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut should_renew = false;
        if renew_on {
            inst.renewed_at
                .retain(|t| now.saturating_sub(*t) < 3_600_000);
            if inst.renewed_at.len() < 3 {
                inst.renewed_at.push(now);
                should_renew = true;
            }
        }
        (ip, epoch, should_renew)
    };
    if !ip.is_empty() {
        match scope {
            ExitScope::OpenCode => mark_spent(state_dir, ROUTE_ID, &ip, ttl_ms, now),
            ExitScope::Kilo => mark_kilo_limited(state_dir, ROUTE_ID, &ip, ttl_ms, now),
            ExitScope::Zai | ExitScope::Other => {}
        }
    }
    if should_renew && find_psiphon_bundle().is_some() {
        let sd = state_dir.to_path_buf();
        let reg = region.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let same_epoch = runtime()
                .lock()
                .ok()
                .is_some_and(|rt| rt.epoch == epoch && rt.instances.contains_key(&reg));
            if same_epoch {
                let _ = start_region(&sd, &reg, true);
            }
        });
    }
}

pub fn record_failed(state_dir: &Path, region: &str, scope: ExitScope) {
    if uses_pool(scope) {
        super::psiphon_opencode_pool::record_failed(region);
        return;
    }
    let should_restart = runtime().lock().ok().and_then(|mut rt| {
        let epoch = rt.epoch;
        let inst = rt.instances.get_mut(region)?;
        inst.failures = inst.failures.saturating_add(1);
        if inst.failures >= 3 && inst.state == "ready" {
            inst.failures = 0;
            Some(epoch)
        } else {
            None
        }
    });
    if let Some(epoch) = should_restart
        && find_psiphon_bundle().is_some()
    {
        let sd = state_dir.to_path_buf();
        let reg = region.to_owned();
        tokio::spawn(async move {
            let same_epoch = runtime()
                .lock()
                .ok()
                .is_some_and(|rt| rt.epoch == epoch && rt.instances.contains_key(&reg));
            if same_epoch {
                let _ = start_region(&sd, &reg, true);
            }
        });
    }
}

/// Returns sorted `(region, port, exit_ip)` for all ready Psiphon instances.
pub fn ready_regions_with_info() -> Vec<(String, u16, String)> {
    regions_for(ExitScope::OpenCode)
}

pub fn regions_for(scope: ExitScope) -> Vec<(String, u16, String)> {
    if uses_pool(scope) {
        return super::psiphon_opencode_pool::ready_regions_with_info();
    }
    let Ok(rt) = runtime().lock() else {
        return Vec::new();
    };
    let mut rows: Vec<(String, u16, String)> = rt
        .instances
        .values()
        .filter(|i| i.state == "ready" && i.port > 0)
        .map(|i| (i.region.clone(), i.port, i.exit_ip.clone()))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[cfg(test)]
#[allow(dead_code)]
pub fn set_test_instances(rows: Vec<(String, u16, String)>) {
    if let Ok(mut rt) = runtime().lock() {
        rt.epoch = rt.epoch.wrapping_add(1);
        rt.test_port = None;
        rt.rr = 0;
        rt.instances.clear();
        for (region, port, exit_ip) in rows {
            rt.instances.insert(
                region.clone(),
                PsiphonInst {
                    generation: uuid::Uuid::new_v4(),
                    tracing: false,
                    region,
                    port,
                    state: "ready".to_owned(),
                    exit_ip,
                    location: String::new(),
                    started_at: 0,
                    ready_at: 1,
                    failures: 0,
                    renewed_at: Vec::new(),
                    error: String::new(),
                    child: None,
                },
            );
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub fn clear_test_instances() {
    if let Ok(mut rt) = runtime().lock() {
        rt.epoch = rt.epoch.wrapping_add(1);
        rt.test_port = None;
        rt.rr = 0;
        rt.instances.clear();
    }
}

pub fn status(settings: &Value) -> Value {
    let installed = find_psiphon_bundle().is_some();
    let cfg = settings.get("psiphon");
    let regions = cfg_regions(settings);
    let mut avail_set: BTreeSet<String> = cfg
        .and_then(|c| c.get("available"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_ascii_uppercase)
                .filter(|s| is_valid_region(s))
                .collect()
        })
        .unwrap_or_else(|| PSIPHON_KNOWN.iter().map(|s| (*s).to_owned()).collect());
    for r in &regions {
        avail_set.insert(r.clone());
    }
    let available: Vec<String> = avail_set.into_iter().collect();
    let now = now_ms();

    let (running, live, busy, last_error, region_rows) = runtime()
        .lock()
        .map(|mut rt| {
            for inst in rt.instances.values_mut() {
                if let Some(ref mut c) = inst.child
                    && let Ok(Some(exit)) = c.try_wait()
                {
                    inst.child = None;
                    inst.state = "failed".to_owned();
                    if inst.error.is_empty() {
                        inst.error = format!(
                            "The Psiphon client stopped (code {})",
                            exit.code()
                                .map_or_else(|| "?".to_owned(), |n| n.to_string())
                        );
                    }
                }
            }
            let live = rt
                .instances
                .values()
                .filter(|i| i.state == "ready")
                .count();
            let rows: Vec<Value> = regions
                .iter()
                .map(|r| {
                    if let Some(i) = rt.instances.get(r) {
                        json!({
                            "region": r,
                            "state": i.state,
                            "port": i.port,
                            "exitIp": i.exit_ip,
                            "location": i.location,
                            "since": i.ready_at,
                            "usedUpUntil": spent_until_for(settings, "psiphon", &i.exit_ip, now),
                            "kiloUntil": kilo_until_for(settings, "psiphon", &i.exit_ip, now),
                            "checking": "",
                            "error": if i.state == "failed" { i.error.as_str() } else { "" },
                        })
                    } else {
                        json!({
                            "region": r,
                            "state": "stopped",
                            "port": 0,
                            "exitIp": "",
                            "location": "",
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

    json!({
        "installed": installed,
        "problem": if installed {
            ""
        } else {
            "The Psiphon client is not installed in resources/psiphon (needs psiphon-tunnel-core, psiphon.json, and server-list.dat)."
        },
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "busy": busy,
        "lastError": last_error,
        "running": running,
        "live": live,
        "config": {
            "enabled": cfg_enabled(settings),
            "autoStart": cfg.and_then(|c| c.get("autoStart")).and_then(Value::as_bool).unwrap_or(false),
            "regions": regions,
            "mode": cfg_mode(settings),
            "pinned": cfg_pinned(settings),
            "skip": cfg.and_then(|c| c.get("skip")).and_then(Value::as_bool).unwrap_or(true),
            "renew": cfg.and_then(|c| c.get("renew")).and_then(Value::as_bool).unwrap_or(true),
        },
        "available": available,
        "updatedAt": cfg.and_then(|c| c.get("updatedAt")).and_then(Value::as_u64).unwrap_or(0),
        "regions": region_rows,
        "spent": spent_count_for(settings, "psiphon", now),
        "autoPool": super::psiphon_opencode_pool::header_summary(),
        "route": {
            "exists": route.is_some(),
            "enabled": route.is_some_and(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(false)),
            "inUse": active_route == ROUTE_ID,
        },
    })
}

#[cfg(test)]
#[tokio::test]
async fn psiphon_status_excludes_starting_regions_and_preserves_service_readiness() {
    let _guard = crate::gateway::native_route_dispatch_tests::VPN_TEST_LOCK.lock().await;
    let until = now_ms() + 60_000;
    let settings = json!({"psiphon":{"regions":["DE","NL","FR"],
        "spent":{"192.0.2.1":until,"192.0.2.2":until}}});
    set_test_instances(vec![
        ("DE".into(), 47100, "192.0.2.1".into()),
        ("NL".into(), 47101, "192.0.2.2".into()),
        ("FR".into(), 47102, "192.0.2.3".into()),
    ]);
    runtime().lock().unwrap().instances.get_mut("FR").unwrap().state = "starting".into();
    let report = status(&settings);
    assert_eq!(report["live"], 2);
    assert_eq!(report["spent"], 2);
    assert_eq!(ready_count(&settings, ExitScope::OpenCode), 0);
    assert!(unavailable_reason(&settings, ExitScope::OpenCode).contains("OpenCode"));
    for scope in [ExitScope::Kilo, ExitScope::Other] {
        assert_eq!(ready_count(&settings, scope), 2);
        assert_eq!(regions_for(scope).len(), 2);
    }
    clear_test_instances();
    assert_eq!(status(&settings)["live"], 0);
    assert!(pick_exit(&settings, &HashSet::new(), ExitScope::Other).is_none());
    assert!(unavailable_reason(&settings, ExitScope::Other).contains("Psiphon is not connected"));
}
