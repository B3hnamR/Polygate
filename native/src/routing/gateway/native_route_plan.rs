use super::native_route_dispatch::{group_live_count, group_ready_count, group_unavailable_reason};
use super::{native_exit_resolver, native_vpn_common::ExitScope};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
};

static KILO_LIMITS: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);
pub(super) fn limit_kilo(id: &str, now: u64, wait: u64) {
    let mut limits = KILO_LIMITS.lock().unwrap_or_else(|e| e.into_inner());
    limits.retain(|_, until| *until > now);
    let until = now.saturating_add(super::kilo_service::KILO_LIMIT_PAUSE_MS.max(wait.saturating_mul(1000)));
    let mark = limits.entry(id.into()).or_default();
    *mark = (*mark).max(until);
}
pub(super) fn mark_free_limit(
    root: &std::path::Path,
    snapshot: &Value,
    id: &str,
    now: u64,
    wait: u64,
) -> bool {
    let Some(old) = snapshot["routes"].as_array().and_then(|a| a.iter().find(|r| r["id"] == id)) else { return false };
    let duration = if wait == 0 { 900_000 } else { wait.saturating_mul(1000) };
    let until = now.saturating_add(duration);
    let result = crate::storage::update_settings(root, |s| {
        let row = s["routes"].as_array_mut().and_then(|a| a.iter_mut().find(|r| r["id"] == id)).ok_or(())?;
        if row["url"] != old["url"] || row["kind"] != old["kind"] || row["token"] != old["token"] {
            return Err(());
        }
        let prior = row["exhaustedUntil"].as_u64().unwrap_or_default();
        row["exhaustedUntil"] = Value::from(prior.max(until));
        Ok(prior <= now)
    });
    matches!(result, Ok(Ok(true)))
}

fn provider_cursor(id: &str, n: usize, peek: bool) -> usize {
    static NEXT: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);
    let mut cursors = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    let next = cursors.entry(id.into()).or_default();
    let at = *next % n;
    if !peek {
        *next = next.wrapping_add(1);
    }
    at
}
pub(super) fn carries(route: &Value, kind: &str) -> bool {
    match route["only"].as_str().unwrap_or("") {
        "" => true,
        "kilo" => matches!(
            kind,
            "kilo" | "openai" | "workbuddy" | "qwenwork" | "zai" | "deepai" | "freebuff"
        ),
        only => only == kind,
    }
}
pub(super) fn may_advance(settings: &Value, config: &Value, next: &str, exhausted: bool) -> bool {
    let ids = config
        .pointer("/routes/ids")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let pinned = ids.is_some() || config["routeId"].as_str().is_some_and(|v| !v.is_empty());
    let own = ids.map_or_else(
        || config["routeId"] == next,
        |v| v.iter().any(|id| id == next),
    );
    if exhausted {
        return own || settings["exhaustedFailover"] != false;
    }
    settings["failover"] != false && (!pinned || own)
}
pub(super) static SPREAD_CURSOR: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
pub(super) fn plan_routes_for_provider(
    settings: &Value,
    config: &Value,
    kind: &str,
    now: u64,
    cursor: &AtomicUsize,
) -> Result<Vec<String>, String> {
    plan(settings, config, kind, now, cursor, "", false)
}

pub(super) fn disconnected_managed_vpn(settings: &Value, rid: &str) -> Option<&'static str> {
    let url = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|r| r["id"] == rid))
        .and_then(|r| r["url"].as_str())
        .unwrap_or("");
    let kind = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|r| r["id"] == rid))
        .and_then(|r| r["kind"].as_str())
        .unwrap_or("");
    if rid == "warp" || kind == "warp" || url.starts_with("warp://") {
        return super::native_warp::pick_live_port(settings).is_none().then_some("warp");
    }
    if rid == "tor" || url.starts_with("tor://") {
        return (!super::native_tor::is_running()).then_some("tor");
    }
    if rid == "lantern" || url.starts_with("lantern://") {
        return (!super::native_lantern::is_running()).then_some("lantern");
    }
    if rid == "urnetwork" || url.starts_with("urnetwork://") {
        return (!super::native_urnetwork::is_running()).then_some("urnetwork");
    }
    if rid == "mullvad" || url.starts_with("mullvad://") {
        return (!super::native_vpn_clients::is_connected("mullvad")).then_some("mullvad");
    }
    if rid == "windscribe" || url.starts_with("windscribe://") {
        return (!super::native_vpn_clients::is_connected("windscribe")).then_some("windscribe");
    }
    None
}

pub(super) fn plan(
    settings: &Value,
    config: &Value,
    kind: &str,
    now: u64,
    spread_cursor: &AtomicUsize,
    model: &str,
    peek: bool,
) -> Result<Vec<String>, String> {
    let failover_enabled = settings
        .get("failover")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let exhausted_failover = settings
        .get("exhaustedFailover")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let allow_direct = settings
        .get("allowDirect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let rotate_on = settings
        .get("rotate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let spread_direct = settings
        .get("spreadDirect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let scope = ExitScope::for_provider(kind, config);

    let routes_arr = settings.get("routes").and_then(Value::as_array);
    let paused_set: Vec<String> = config
        .pointer("/routes/paused")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let public_pool = |id: &str| {
        id == "proxy-pool" && !matches!(kind, "free" | "kilo" | "zai" | "deepai" | "freebuff")
    };
    let spent = |r: &Value| match scope {
        ExitScope::OpenCode => r["exhaustedUntil"].as_u64().unwrap_or_default() > now,
        ExitScope::Kilo => KILO_LIMITS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(r["id"].as_str().unwrap_or_default())
            .is_some_and(|&until| until > now),
        _ => false,
    };
    let route_usable = |rid: &str| -> bool {
        if paused_set.iter().any(|p| p == rid) {
            return false;
        }
        let configured = routes_arr.and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(rid))
        });
        if configured.is_none() && !(rid == "direct" && routes_arr.is_none()) {
            return false;
        }
        if let Some(m) = configured {
            if !carries(m, kind) {
                return false;
            }
            if m.get("enabled").and_then(Value::as_bool) == Some(false)
                || m.get("paused").and_then(Value::as_bool) == Some(true)
            {
                return false;
            }
            if m.get("cooldownUntil")
                .and_then(Value::as_u64)
                .is_some_and(|u| u > now)
            {
                return false;
            }
            if spent(m)
                || (m["kind"] == "warp" && super::native_warp::pick_live_port(settings).is_none())
            {
                return false;
            }
            let murl = m["url"].as_str().unwrap_or("");
            let extra_down = (rid == "tor" || murl.starts_with("tor://"))
                && !super::native_tor::is_running()
                || (rid == "lantern" || murl.starts_with("lantern://"))
                    && !super::native_lantern::is_running()
                || (rid == "urnetwork" || murl.starts_with("urnetwork://"))
                    && !super::native_urnetwork::is_running()
                || (rid == "mullvad" || murl.starts_with("mullvad://"))
                    && !super::native_vpn_clients::is_connected("mullvad")
                || (rid == "windscribe" || murl.starts_with("windscribe://"))
                    && !super::native_vpn_clients::is_connected("windscribe");
            if extra_down {
                return false;
            }
        }
        if let Some(group) = native_exit_resolver::exit_group_of(settings, rid)
            && group_ready_count(settings, group, scope) == 0
        {
            return false;
        }
        true
    };

    let explicit_ids: Option<Vec<String>> = config
        .pointer("/routes/ids")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .or_else(|| {
            config
                .get("routeId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
        });

    if explicit_ids
        .as_ref()
        .is_some_and(|ids| ids.iter().all(|id| paused_set.contains(id)))
    {
        if let Some(name) = config["name"].as_str().filter(|name| !name.trim().is_empty()) {
            return Err(format!("Every route of {name} is paused. Resume a route in Routing."));
        }
        return Err("Every provider route is paused. Resume a route in Routing.".into());
    }
    if kind == "zai" && settings.pointer("/zai/poolMode").and_then(Value::as_str) == Some("single")
    {
        let id = explicit_ids
            .as_ref()
            .and_then(|v| v.first())
            .map_or("direct", String::as_str);
        let steady = routes_arr
            .and_then(|a| a.iter().find(|r| r["id"] == id))
            .is_some_and(|r| {
                r["kind"] == "direct"
                    || (r["kind"] == "proxy"
                        && !matches!(id, "proxy-pool" | "deepai-proxy-pool")
                        && native_exit_resolver::exit_group_of(settings, id).is_none()
                        && !r["poolUrls"].as_array().is_some_and(|a| !a.is_empty()))
            });
        return if steady && route_usable(id) {
            Ok(vec![id.into()])
        } else {
            Err("Z.ai requires Direct or one steady proxy".into())
        };
    }
    let allow_backups = matches!(kind, "free" | "kilo")
        && config
            .pointer("/routes/backups")
            .and_then(Value::as_bool)
            .unwrap_or(kind == "free" && config.get("routes").is_none())
        && exhausted_failover;

    let append_global_backups = |ids: &mut Vec<String>| {
        if let Some(arr) = routes_arr {
            let mut sorted: Vec<_> = arr.iter().collect();
            sorted.sort_by_key(|r| match r["kind"].as_str() {
                Some("warp") => 0,
                Some("direct") => 2,
                _ => 1,
            });
            for r in sorted {
                let rid = r.get("id").and_then(Value::as_str).unwrap_or("");
                if rid.is_empty()
                    || public_pool(rid)
                    || r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                    || ids.iter().any(|x| x == rid)
                {
                    continue;
                }
                let rkind = r.get("kind").and_then(Value::as_str).unwrap_or("");
                if rkind == "direct" && !allow_direct {
                    continue;
                }
                if route_usable(rid) {
                    ids.push(rid.to_owned());
                }
            }
        }
    };

    let mut route_ids: Vec<String> = Vec::new();
    if let Some(exp) = explicit_ids {
        for rid in &exp {
            if route_usable(rid) && !route_ids.iter().any(|x| x == rid) {
                route_ids.push(rid.clone());
            }
        }
        // If explicit exit-group or managed VPN route(s) are strictly disconnected (not merely used up),
        // never leak to backup routes even when `backups: true`.
        let all_groups_disconnected = route_ids.is_empty()
            && !exp.is_empty()
            && exp.iter().all(|rid| {
                native_exit_resolver::exit_group_of(settings, rid)
                    .is_some_and(|g| group_live_count(g, scope) == 0)
                    || disconnected_managed_vpn(settings, rid).is_some()
            });
        if all_groups_disconnected {
            if let Some(group) = exp
                .iter()
                .find_map(|rid| native_exit_resolver::exit_group_of(settings, rid))
            {
                return Err(group_unavailable_reason(settings, group, scope));
            }
            if let Some(label) = exp.iter().find_map(|rid| disconnected_managed_vpn(settings, rid))
            {
                return Err(format!("Selected VPN route '{label}' is not connected"));
            }
        }
        if config.pointer("/routes/spread") == Some(&Value::Bool(true)) && route_ids.len() > 1 {
            let n = route_ids.len();
            let at = provider_cursor(config["id"].as_str().unwrap_or(kind), n, peek);
            route_ids.rotate_left(at);
        }
        if allow_backups {
            append_global_backups(&mut route_ids);
        }
        if route_ids.is_empty() {
            if let Some(group) = exp
                .iter()
                .find_map(|rid| native_exit_resolver::exit_group_of(settings, rid))
            {
                return Err(group_unavailable_reason(settings, group, scope));
            }
            if let Some(id) = exp.iter().find(|id| {
                routes_arr.is_some_and(|routes| routes.iter().any(|r| {
                    r["id"].as_str() == Some(id.as_str()) && r["enabled"] == false
                }))
            }) {
                return Err(format!("Route {id} is switched off. Choose another route on the Providers page."));
            }
            // Only explain a specific cooldown when it is the sole selected exit.
            if let [id] = exp.as_slice()
                && let Some(route) = routes_arr.and_then(|rows| rows.iter().find(|r| r["id"] == *id))
                && carries(route, kind) && route["paused"] != true
                && let Some(until) = route["cooldownUntil"].as_u64().filter(|&t| t > now)
            {
                let name = route["name"].as_str().filter(|s| !s.is_empty())
                    .unwrap_or(if id == "direct" { "Direct connection" } else { id });
                let seconds = (until / 1000) % 86400;
                return Err(format!(
                    "{name} is resting after errors until {:02}:{:02}:{:02} UTC ({} s remaining). Resume it on the Routes page.",
                    seconds / 3600, seconds / 60 % 60, seconds % 60, (until - now).div_ceil(1000)
                ));
            }
            if !allow_backups && matches!(kind, "free" | "kilo")
                && !exp.is_empty()
                && exp.iter().all(|id| routes_arr.is_some_and(|routes| routes.iter()
                    .any(|r| r["id"] == *id && spent(r))))
            {
                let advice = if !exhausted_failover {
                    "Exhaustion failover is disabled in Routing."
                } else {
                    "Check the provider setting 'Let it move on to the backup exits'."
                };
                return Err(format!("The selected routes are limited for this provider. {advice}"));
            }
            return Err(
                "None of the routes chosen for this provider can take this request right now."
                    .to_owned(),
            );
        }
        return Ok(route_ids);
    }

    let selected = settings["routeId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or("direct");
    let current = routes_arr.and_then(|arr| arr.iter().find(|r| r["id"] == selected));
    if rotate_on {
        let mut pool: Vec<_> = routes_arr
            .into_iter()
            .flatten()
            .filter(|r| r["ephemeral"] != true && (r["kind"] != "direct" || spread_direct))
            .filter(|r| {
                r["id"]
                    .as_str()
                    .is_some_and(|id| !public_pool(id) && route_usable(id))
            })
            .filter(|r| {
                model.is_empty()
                    || r["models"].as_array().is_none_or(|a| {
                        a.is_empty()
                            || a.iter()
                                .filter_map(Value::as_str)
                                .any(|x| x == model || model.ends_with(&format!("/{x}")))
                    })
            })
            .collect();
        if !pool.is_empty() {
            let n = pool.len();
            let at = match settings["strategy"].as_str().unwrap_or("single") {
                "fastest" => {
                    pool.sort_by_key(|r| r["latency"].as_u64());
                    0
                }
                "random" if !peek => uuid::Uuid::new_v4().as_u128() as usize % n,
                "round_robin" | "single" => {
                    if peek || n == 1 {
                        spread_cursor.load(Ordering::Relaxed) % n
                    } else {
                        spread_cursor.fetch_add(1, Ordering::Relaxed) % n
                    }
                }
                _ => pool
                    .iter()
                    .position(|r| r["id"] == selected)
                    .unwrap_or_default(),
            };
            route_ids.push(pool[at]["id"].as_str().unwrap().to_owned());
        } else if current.is_some_and(spent) && exhausted_failover {
            append_global_backups(&mut route_ids);
        } else if allow_direct && route_usable("direct") {
            route_ids.push("direct".into());
        } else {
            let reason = if routes_arr.is_some_and(|routes| {
                routes.iter().any(|r| r["id"] == "direct" && r["enabled"] == false)
            }) {
                "Direct is switched off."
            } else if !allow_direct && !spread_direct && route_usable("direct") {
                "Direct fallback is disabled. Choose \"In the spread\" under Your own address on the Routing page to include Direct."
            } else if !allow_direct {
                "Direct fallback is disabled. Check Your own address on the Routing page."
            } else {
                "Direct is also unavailable."
            };
            return Err(format!("No eligible route in the rotation. {reason}"));
        }
    } else if route_usable(selected) {
        route_ids.push(selected.into());
    } else if let Some(r) =
        current.filter(|r| r["enabled"] != false && r["paused"] != true && carries(r, kind))
    {
        if let Some(label) = disconnected_managed_vpn(settings, selected) {
            return Err(format!("Selected VPN route '{label}' is not connected"));
        }
        let transport = r["cooldownUntil"].as_u64().is_some_and(|u| u > now);
        let can_switch = if transport || !spent(r) {
            failover_enabled
        } else {
            exhausted_failover
        };
        if can_switch {
            append_global_backups(&mut route_ids);
        }
    } else {
        return Err("Selected route is disabled, missing or restricted".into());
    }
    if !route_ids.is_empty() && (failover_enabled || exhausted_failover) {
        append_global_backups(&mut route_ids);
    }
    if route_ids.is_empty() && routes_arr.is_none() {
        route_ids.push("direct".to_owned());
    }
    if route_ids.is_empty() {
        if let Some(group) = native_exit_resolver::exit_group_of(settings, selected) {
            return Err(group_unavailable_reason(settings, group, scope));
        }
        return Err("All configured routes are unavailable or cooling down.".to_owned());
    }
    Ok(route_ids)
}

pub(super) fn provider_exit(
    settings: &Value,
    config: &Value,
    kind: &str,
    proxies: &super::proxy_pool::ProxyPool,
    now: u64,
) -> Result<(String, super::compatible_exit::Exit), String> {
    if config["enabled"] == false {
        return Err("Provider is disabled".into());
    }
    let ids = plan(settings, config, kind, now, &SPREAD_CURSOR, "", false)?;
    let id = ids.first().ok_or("No usable route")?;
    native_exit_resolver::resolve_scoped_exit(
        settings, Some(id), proxies, now, ExitScope::for_provider(kind, config),
    )
}

#[test]
fn preview_spread_and_global_transport_eligibility() {
    let mut s = serde_json::json!({"routeId":"a","routes":[{"id":"a","kind":"proxy","latency":50,"models":["m"]},{"id":"b","kind":"proxy","latency":80},{"id":"direct","kind":"direct"}]});
    let p = serde_json::json!({"id":"fixture-peek","routes":{"ids":["a","b"],"spread":true}});
    let cursor = AtomicUsize::new(0);
    let first = |s: &Value, p: &Value, model: &str, peek| {
        plan(s, p, "openai", 10, &cursor, model, peek).map(|ids| ids[0].clone())
    };
    assert_eq!(
        first(&s, &p, "", true).unwrap(),
        first(&s, &p, "", false).unwrap()
    );
    s["rotate"] = Value::Bool(true);
    s["strategy"] = Value::from("fastest");
    assert_eq!(first(&s, &Value::Null, "p/m", false).unwrap(), "a");
    assert_eq!(first(&s, &Value::Null, "p/other", false).unwrap(), "b");
    s["rotate"] = Value::Bool(false);
    s["routes"][0]["cooldownUntil"] = Value::from(20);
    s["failover"] = Value::Bool(false);
    assert!(first(&s, &Value::Null, "", false).is_err());
    s["routes"][0]["enabled"] = Value::Bool(false);
    s["failover"] = Value::Bool(true);
    assert!(first(&s, &Value::Null, "", false).is_err());
}

#[test]
fn shared_relays_respect_provider_lists_and_independent_limits() {
    let settings = serde_json::json!({
        "routeId":"direct","allowDirect":true,"exhaustedFailover":true,
        "routes":[{"id":"direct","kind":"direct","exhaustedUntil":100},
                  {"id":"r-first","kind":"relay"},{"id":"r-next","kind":"relay"}]
    });
    let cursor = AtomicUsize::new(0);
    let list = |kind, p:&Value| plan(&settings,p,kind,10,&cursor,"",true).unwrap();
    let global = Value::Null;
    assert_eq!(list("free",&global), ["r-first","r-next"]);
    let server = serde_json::json!({"kind":"opencode","baseUrl":"https://server.example"});
    assert_eq!(list("opencode",&server)[0],"direct");
    for kind in ["kilo","openai","workbuddy","freebuff","deepai","qwenwork","zai"] {
        assert_eq!(list(kind,&global)[0],"direct");
        let p = serde_json::json!({"routes":{"ids":["r-next","r-first"],"paused":["r-first"]}});
        assert_eq!(list(kind,&p),["r-next"]);
        assert!(!may_advance(&settings,&p,"direct",false));
    }
    let p = serde_json::json!({"routes":{"ids":["direct","r-first"],"backups":true}});
    assert_eq!(list("free",&p),["r-first","r-next"]);
    assert_eq!(list("openai",&p),["direct","r-first"]);
    assert!(may_advance(&settings,&p,"r-next",true));
    assert!(!may_advance(&settings,&p,"r-next",false));
}

#[test]
fn exit_wait_persists_without_shortening_or_marking_a_replaced_relay() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"),[7u8;32]).unwrap();
    let mut s = serde_json::json!({"providers":[],"routes":[{"id":"r","kind":"relay","url":"https://old.example"}]});
    crate::storage::save_settings(root,s.clone()).unwrap();
    mark_free_limit(root,&s,"r",100,3600);
    mark_free_limit(root,&s,"r",200,2);
    assert_eq!(crate::storage::load_settings(root).unwrap()["routes"][0]["exhaustedUntil"],3600100);
    s["routes"][0]["url"] = Value::from("https://new.example");
    mark_free_limit(root,&s,"r",200,9000);
    assert_eq!(crate::storage::load_settings(root).unwrap()["routes"][0]["exhaustedUntil"],3600100);
}

#[tokio::test]
async fn route_policy_preserves_pauses_and_separate_provider_cursors_after_reload() {
    let dir = tempfile::tempdir().unwrap();
    crate::storage::prepare(dir.path()).await.unwrap();
    let config = |id: &str| serde_json::json!({
        "id":id, "kind":"openai", "enabled":true,
        "routes":{"ids":["first","second"], "spread":true}
    });
    let settings = serde_json::json!({
        "providers":[config("reload-one"),config("reload-two")],
        "routeId":"direct", "allowDirect":true,
        "routes":[{"id":"direct","kind":"direct"},{"id":"first","kind":"proxy"},
                  {"id":"second","kind":"proxy"}]
    });
    crate::storage::save_settings(dir.path(), settings).unwrap();
    let settings = crate::storage::load_settings(dir.path()).unwrap();
    let cursor = AtomicUsize::new(0);
    let next = |config: &Value, peek| plan(&settings, config, "openai", 10, &cursor, "", peek)
        .map(|routes| routes[0].clone());
    let mut one = settings["providers"][0].clone();
    assert_eq!(next(&one, true).unwrap(), "first");
    assert_eq!(next(&one, false).unwrap(), "first");
    assert_eq!(next(&one, false).unwrap(), "second");
    assert_eq!(next(&settings["providers"][1], false).unwrap(), "first");
    one["routes"]["paused"] = serde_json::json!(["first"]);
    assert_eq!(next(&one, false).unwrap(), "second");
    one["routes"]["paused"] = serde_json::json!(["first","second"]);
    assert!(next(&one, false).is_err());
}

// Former provider-routes.test.ts: a preview sees the same eligible chain
// as dispatch, without consuming a turn or reviving a paused entry.
#[test]
fn pinned_spread_preview_excludes_paused_and_unlisted_routes() {
    let settings = serde_json::json!({
        "routeId":"direct", "allowDirect":true, "failover":true,
        "routes":[{"id":"direct","kind":"direct"},{"id":"a","kind":"proxy"},
                  {"id":"b","kind":"proxy"},{"id":"c","kind":"proxy"},
                  {"id":"proxy-pool","kind":"proxy"}]
    });
    let mut provider = serde_json::json!({
        "id":"paused-preview-regression",
        "routes":{"ids":["a","b","c"],"paused":["b"],"spread":true,"backups":false}
    });
    let cursor = AtomicUsize::new(0);
    let list = |p: &Value, peek| plan(&settings, p, "openai", 10, &cursor, "m", peek);
    for expected in [["a","c"], ["c","a"], ["a","c"]] {
        assert_eq!(list(&provider, true).unwrap(), expected);
        assert_eq!(list(&provider, true).unwrap(), expected);
        assert_eq!(list(&provider, false).unwrap(), expected);
    }
    provider["routes"]["paused"] = serde_json::json!(["a","b","c"]);
    for peek in [true, false] {
        assert!(!list(&provider, peek).unwrap_err().is_empty());
    }
    assert_eq!(cursor.load(Ordering::Relaxed), 0);
}

#[test]
fn pinned_order_refusal_and_legacy_backup_scope() {
    let mut s = serde_json::json!({"routeId":"outside","routes":[
        {"id":"direct","kind":"direct"},{"id":"a","kind":"proxy"},
        {"id":"outside","kind":"proxy"},{"id":"proxy-pool","kind":"proxy"}]});
    let cursor = AtomicUsize::new(0);
    let list = |settings: &Value, config: &Value, kind: &str| plan(settings, config, kind, 100, &cursor, "m", true);
    let p = serde_json::json!({"routes":{"ids":["a","direct"]}});
    let single = serde_json::json!({"routeId":"a"});
    assert_eq!(list(&s, &p, "openai").unwrap(), ["a","direct"]);
    assert_eq!(list(&s, &single, "openai").unwrap(), ["a"]);
    assert!(list(&s, &single, "free").unwrap().iter().any(|id| id=="outside"));
    let unpinned = list(&s, &Value::Null, "openai").unwrap();
    assert_eq!(unpinned[0], "outside");
    assert!(!unpinned.iter().any(|id| id=="proxy-pool"));
    s["routes"][1]["enabled"] = Value::Bool(false);
    assert_eq!(list(&s, &p, "openai").unwrap(), ["direct"]);
    let reason = list(&s, &single, "openai").unwrap_err();
    assert!(reason.contains("a is switched off") && reason.contains("Providers page"));
}

#[cfg(test)]
#[path = "provider_plan_tests.rs"]
mod provider_plan_tests;
