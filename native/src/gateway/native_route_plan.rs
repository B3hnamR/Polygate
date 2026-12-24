use super::native_route_dispatch::{group_live_count, group_ready_count, group_unavailable_reason};
use super::{native_exit_resolver, native_vpn_common::ExitScope};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
};

fn provider_cursor(id: &str, n: usize) -> usize {
    static NEXT: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);
    let mut cursors = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    let next = cursors.entry(id.into()).or_default();
    let at = *next % n;
    *next = (at + 1) % n;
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
pub(super) fn plan_routes_for_provider(
    settings: &Value,
    config: &Value,
    kind: &str,
    now: u64,
    spread_cursor: &AtomicUsize,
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
    let scope = ExitScope::from_provider_kind(kind);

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
            if matches!(scope, ExitScope::OpenCode)
                && m.get("exhaustedUntil")
                    .and_then(Value::as_u64)
                    .is_some_and(|u| u > now)
            {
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
        // If explicit exit-group route(s) are strictly disconnected (not merely used up),
        // never leak to backup routes even when `backups: true`.
        let all_groups_disconnected = route_ids.is_empty()
            && !exp.is_empty()
            && exp.iter().all(|rid| {
                native_exit_resolver::exit_group_of(settings, rid)
                    .is_some_and(|g| group_live_count(g) == 0)
            });
        if all_groups_disconnected
            && let Some(group) = exp
                .iter()
                .find_map(|rid| native_exit_resolver::exit_group_of(settings, rid))
        {
            return Err(group_unavailable_reason(settings, group, scope));
        }
        if config.pointer("/routes/spread") == Some(&Value::Bool(true)) && route_ids.len() > 1 {
            let n = route_ids.len();
            let at = provider_cursor(config["id"].as_str().unwrap_or(kind), n);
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
            return Err(
                "None of the routes chosen for this provider can take this request right now."
                    .to_owned(),
            );
        }
        return Ok(route_ids);
    }

    if rotate_on && let Some(arr) = routes_arr {
        let mut pool: Vec<String> = arr
            .iter()
            .filter(|r| !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false))
            .filter(|r| r.get("kind").and_then(Value::as_str) != Some("direct") || spread_direct)
            .filter_map(|r| r.get("id").and_then(Value::as_str))
            .filter(|rid| route_usable(rid))
            .map(str::to_owned)
            .collect();
        if pool.len() > 1 {
            let off = spread_cursor.fetch_add(1, Ordering::Relaxed) % pool.len();
            pool.rotate_left(off);
        }
        route_ids.extend(pool);
    }
    let active = settings
        .get("routeId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if route_ids.is_empty()
        && let Some(act) = active
        && route_usable(act)
    {
        route_ids.push(act.to_owned());
    }
    if failover_enabled || exhausted_failover {
        append_global_backups(&mut route_ids);
    }
    if route_ids.is_empty() && routes_arr.is_none() {
        route_ids.push("direct".to_owned());
    }
    if route_ids.is_empty() {
        if let Some(act) = active
            && let Some(group) = native_exit_resolver::exit_group_of(settings, act)
        {
            return Err(group_unavailable_reason(settings, group, scope));
        }
        return Err("All configured routes are unavailable or cooling down.".to_owned());
    }
    Ok(route_ids)
}

pub(super) fn provider_exit(settings:&Value,config:&Value,kind:&str,proxies:&super::proxy_pool::ProxyPool,now:u64)->Result<(String,super::compatible_exit::Exit),String>{
 static CURSOR:AtomicUsize=AtomicUsize::new(0);
 if config["enabled"]==false{return Err("Provider is disabled".into());}
 let ids=plan_routes_for_provider(settings,config,kind,now,&CURSOR)?;
 let id=ids.first().ok_or("No usable route")?;
 native_exit_resolver::resolve_exit(settings,Some(id),proxies,now)
}
