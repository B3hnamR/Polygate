//! Extended native Rust `/admin/*` endpoints for the Bun-free standalone server.
//! Covers `/admin/state`, route/key/provider deletes, password change + signout-all,
//! account CRUD + pool sync, MCP hub admin, VPN status/stop, and Agent journal routes.
#![allow(dead_code)]
use super::account_store;
use super::admin_crud;
use super::admin_read;
use super::dashboard_auth;
use super::mcp_hub::McpServerEntry;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.map_err(|_| {
        super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "too_large" }),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": "bad_json" }))
    })
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn save_or_500(state: &StandaloneState, settings: Value) -> Option<Response> {
    crate::storage::save_settings(&state.backend.state_dir, settings)
        .err()
        .map(|_| {
            super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "save_failed" }),
            )
        })
}

fn pool_for<'a>(
    state: &'a StandaloneState,
    provider: &str,
) -> Option<&'a super::pool_coordinator::PoolCoordinator> {
    match provider {
        "zai" => Some(&state.providers.zai.pool),
        "qwenwork" => Some(&state.providers.qwenwork.pool),
        "workbuddy" => Some(&state.providers.workbuddy.pool),
        "deepai" => Some(&state.providers.deepai.pool),
        "freebuff" => Some(&state.providers.freebuff.pool),
        _ => None,
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    let now = now_ms();
    match (method, path) {
        (&Method::GET, "/admin/version") => Some(ok_json(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "label": "v2-Rust",
        }))),
        (&Method::GET, "/admin/providers")
        | (&Method::GET, "/admin/routes")
        | (&Method::GET, "/admin/keys") => {
            let field = match path {
                "/admin/providers" => "providers",
                "/admin/routes" => "routes",
                _ => "keys",
            };
            let mut raw =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            if field == "keys" {
                state.keys.overlay(&mut raw);
            }
            let public = admin_read::public_settings(&raw);
            let value = public.get(field).cloned().unwrap_or_else(|| json!([]));
            Some(ok_json(json!({ field: value })))
        }
        (&Method::GET, "/admin/state") => {
            let mut raw =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            state.keys.overlay(&mut raw);
            let mut public = admin_read::public_settings(&raw);
            if let Some(obj) = public.as_object_mut() {
                obj.entry("enabled").or_insert(json!(true));
                obj.entry("providers").or_insert(json!([]));
                obj.entry("routes").or_insert(json!([]));
                obj.entry("keys").or_insert(json!([]));
                obj.entry("chains").or_insert(json!([]));
                obj.entry("routeId").or_insert(json!("direct"));
                obj.entry("strategy").or_insert(json!("single"));
                obj.entry("fallback").or_insert(json!(true));
                obj.entry("rotate").or_insert(json!(false));
                obj.entry("cooldowns").or_insert(json!(true));
                obj.entry("autoProbe").or_insert(json!(false));
                obj.entry("failover").or_insert(json!(true));
                obj.entry("allowDirect").or_insert(json!(true));
                obj.entry("maxConcurrent").or_insert(json!(0));
                obj.entry("maxQueue").or_insert(json!(32));
                obj.entry("queueWaitMs").or_insert(json!(0));
                obj.entry("timeoutMs").or_insert(json!(120000));
                obj.entry("retries").or_insert(json!(1));
                obj.entry("refreshMinutes").or_insert(json!(30));
                obj.entry("deployTokens").or_insert(json!({}));
                obj.entry("deployAccounts").or_insert(json!({}));
            }
            let enabled = public
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let surfshark_enabled = raw
                .get("surfshark")
                .and_then(|s| s.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let enabled_provider_ids: std::collections::HashSet<String> = public
                .get("providers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                        .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let mut models_list: Vec<_> = state
                .models
                .all()
                .into_iter()
                .filter(|m| enabled_provider_ids.contains(&m.provider_id))
                .collect();
            models_list.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
            let usable_models_count = models_list
                .iter()
                .filter(|m| {
                    m.state != super::model_registry::ModelState::Unavailable
                        && m.cooldown_until <= now as f64
                })
                .count();
            let routes_count = public
                .get("routes")
                .and_then(Value::as_array)
                .map_or(0, |arr| {
                    arr.iter()
                        .filter(|r| {
                            r.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                                && !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                        })
                        .count()
                });
            let unread_notices =
                super::native_notifications::list_notices(&state.backend.state_dir)
                    .get("unread")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            let report=super::native_readiness::evaluate(&raw,&models_list,now,state.backend.started.elapsed().as_secs()<30,state.models.catalog_issues(&raw));
            let issues=&report["issues"];
            let ready_state = if !enabled {
                "paused"
            } else if issues.as_array().is_some_and(|a|!a.is_empty()) {
                "attention"
            } else if report["starting"]==true { "starting" } else {
                "ready"
            };
            let logs = state.metrics.recent_logs(100);
            let stats = state.metrics.stats_summary();
            let (active,waiting)=state.keys.counts();
            let identity = state.providers.opencode.snapshot();
            let platform = if cfg!(windows) {
                "win32"
            } else if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            };
            let selected_route = public
                .get("routeId")
                .and_then(Value::as_str)
                .unwrap_or("direct");
            let backup_on = public
                .get("exhaustedFailover")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let allow_direct = public
                .get("allowDirect")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let rotate_on = public
                .get("rotate")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let spread_direct = public
                .get("spreadDirect")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut route_info = serde_json::Map::new();
            let mut backup_routes = Vec::new();
            let mut spread_routes = Vec::new();
            // Public settings omit Surfshark configuration. Compute readiness
            // using private state and send only counts and sanitized status.
            let psi_live = super::native_psiphon::live_count();
            let psi_ready = super::native_psiphon::ready_count(
                &raw,
                super::native_vpn_common::ExitScope::OpenCode,
            );
            let sf_live = super::native_surfshark::live_count();
            let sf_ready = super::native_surfshark::ready_count(
                &raw,
                super::native_vpn_common::ExitScope::OpenCode,
            );
            if let Some(arr) = public.get("routes").and_then(Value::as_array) {
                let mut backup_pool: Option<Value> = None;
                let mut backup_warp: Vec<Value> = Vec::new();
                let mut backup_other: Vec<Value> = Vec::new();
                let mut backup_direct: Option<Value> = None;
                for r in arr {
                    let rid = r.get("id").and_then(Value::as_str).unwrap_or("");
                    if rid.is_empty() {
                        continue;
                    }
                    let eph = r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false);
                    if eph {
                        continue;
                    }
                    let en = r.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let kind = r.get("kind").and_then(Value::as_str).unwrap_or("proxy");
                    let name = r
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(rid);
                    let st = r.get("status").and_then(Value::as_str).unwrap_or("");
                    let cd = r.get("cooldownUntil").and_then(Value::as_u64).unwrap_or(0);
                    let ex = r.get("exhaustedUntil").and_then(Value::as_u64).unwrap_or(0);
                    let role = if !en {
                        "off"
                    } else if rid == selected_route {
                        "active"
                    } else if backup_on
                        && (rid == "proxy-pool" || kind != "direct" || allow_direct)
                    {
                        "backup"
                    } else {
                        "off"
                    };
                    let (tone, label) = if !en {
                        ("neutral", "Disabled")
                    } else if ex > now {
                        ("cooldown", "OpenCode limit/access error")
                    } else if cd > now {
                        ("cooldown", "Cooling down")
                    } else if st == "used-up" && matches!(rid, "psiphon" | "surfshark") {
                        ("cooldown", "Last test: provider limit")
                    } else if st == "healthy" {
                        ("healthy", "Healthy")
                    } else if st.starts_with("HTTP") {
                        ("cooldown", st)
                    } else if st == "unreachable" || !st.is_empty() {
                        ("error", st)
                    } else {
                        ("neutral", "Not tested")
                    };
                    let detail = match rid {
                        "psiphon" => format!("{psi_ready}/{psi_live} regions ready for OpenCode Free"),
                        "surfshark" if super::surfshark_opencode_pool::is_active() => {
                            super::surfshark_opencode_pool::route_detail()
                        }
                        "surfshark" => format!("{sf_ready}/{sf_live} locations ready for OpenCode Free"),
                        "tor" if super::tor_opencode_pool::is_active() => {
                            super::tor_opencode_pool::route_detail()
                        }
                        "tor" => match (super::native_tor::is_running(), super::native_tor::current_ip()) {
                            (true, Some(ip)) => format!("connected · {ip}"),
                            (true, None) => "connected".to_owned(),
                            _ => "not connected".to_owned(),
                        },
                        "lantern" => match (super::native_lantern::is_running(), super::native_lantern::current_ip()) {
                            (true, Some(ip)) => format!("connected · {ip}"),
                            (true, None) => "connected".to_owned(),
                            _ => "not connected".to_owned(),
                        },
                        "urnetwork" => match (super::native_urnetwork::is_running(), super::native_urnetwork::current_ip()) {
                            (true, Some(ip)) => format!("connected · {ip}"),
                            (true, None) => "connected".to_owned(),
                            _ => "not connected".to_owned(),
                        },
                        "mullvad" | "windscribe" => match (
                            super::native_vpn_clients::is_connected(rid),
                            super::native_vpn_clients::current_ip(rid),
                        ) {
                            (true, Some(ip)) => format!("connected · {ip}"),
                            (true, None) => "connected".to_owned(),
                            _ => "not connected".to_owned(),
                        },
                        _ => st.to_owned(),
                    };
                    route_info.insert(
                        rid.to_owned(),
                        json!({ "role": role, "tone": tone, "label": label, "detail": detail }),
                    );
                    if backup_on && rid != selected_route {
                        let cooling = cd > now || ex > now;
                        let usable = match rid {
                            "psiphon" => en && !cooling && psi_ready > 0,
                            "surfshark" => en && !cooling && sf_ready > 0,
                            "tor" => en && !cooling && super::native_tor::is_running(),
                            "lantern" => en && !cooling && super::native_lantern::is_running(),
                            "urnetwork" => en && !cooling && super::native_urnetwork::is_running(),
                            "mullvad" => en && !cooling && super::native_vpn_clients::is_connected("mullvad"),
                            "windscribe" => en && !cooling && super::native_vpn_clients::is_connected("windscribe"),
                            "direct" => en && allow_direct && !cooling,
                            _ => en && !cooling,
                        };
                        let why = if !en {
                            if kind == "direct" {
                                "switched off".to_owned()
                            } else {
                                "disabled".to_owned()
                            }
                        } else if ex > now {
                            "used up today".to_owned()
                        } else if cd > now {
                            "cooling down".to_owned()
                        } else if rid == "psiphon" {
                            if psi_ready > 0 {
                                format!("{psi_ready} region(s) ready")
                            } else if psi_live > 0 {
                                "every region used up".to_owned()
                            } else {
                                "not connected".to_owned()
                            }
                        } else if rid == "surfshark" {
                            if sf_ready > 0 {
                                format!("{sf_ready} location(s) ready")
                            } else if sf_live > 0 {
                                "every location used up".to_owned()
                            } else {
                                "not connected".to_owned()
                            }
                        } else if rid == "tor" {
                            if super::native_tor::is_running() { "ready".to_owned() } else { "not connected".to_owned() }
                        } else if rid == "lantern" {
                            if super::native_lantern::is_running() { "ready".to_owned() } else { "not connected".to_owned() }
                        } else if rid == "urnetwork" {
                            if super::native_urnetwork::is_running() { "ready".to_owned() } else { "not connected".to_owned() }
                        } else if matches!(rid, "mullvad" | "windscribe") {
                            if super::native_vpn_clients::is_connected(rid) { "ready".to_owned() } else { "not connected".to_owned() }
                        } else if kind == "direct" {
                            if allow_direct {
                                "allowed as last resort".to_owned()
                            } else {
                                "not a backup (see Your own address)".to_owned()
                            }
                        } else {
                            "ready".to_owned()
                        };
                        let entry = json!({
                            "id": rid,
                            "name": name,
                            "usable": usable,
                            "why": why,
                        });
                        if rid == "proxy-pool" {
                            backup_pool = Some(entry);
                        } else if kind == "direct" {
                            backup_direct = Some(entry);
                        } else if kind == "warp" {
                            backup_warp.push(entry);
                        } else {
                            backup_other.push(entry);
                        }
                    }
                    if rotate_on && en && (kind != "direct" || spread_direct) {
                        spread_routes.push(json!(rid));
                    }
                }
                if let Some(p) = backup_pool {
                    backup_routes.push(p);
                }
                backup_routes.extend(backup_warp);
                backup_routes.extend(backup_other);
                if let Some(d) = backup_direct {
                    backup_routes.push(d);
                }
            }
            let live_vpn = json!({
                "warp": super::native_warp::status(&public),
                "psiphon": super::native_psiphon::status(&raw),
                "surfshark": super::native_surfshark::status(&raw),
                "tor": super::native_tor::status(&state.backend.state_dir, &public),
                "lantern": super::native_lantern::status(&state.backend.state_dir, &public),
                "urnetwork": super::native_urnetwork::status(&raw),
                "mullvad": super::native_vpn_clients::status(&state.backend.state_dir, &public, "mullvad"),
                "windscribe": super::native_vpn_clients::status(&state.backend.state_dir, &public, "windscribe"),
            });
            Some(ok_json(json!({
                "settings": public,
                "surfsharkEnabled": surfshark_enabled,
                "inboxWarnings": super::native_readiness::inbox(&raw),
                "poolCounts": state.providers.pool_counts(now),
                "models": models_list,
                "logs": logs,
                "stats": stats,
                "queue": { "active": active, "waiting": waiting },
                "identity": {
                    "version": identity.version,
                    "userAgent": identity.user_agent,
                    "source": "native",
                },
                "ready": {
                    "ready": ready_state == "ready",
                    "state": ready_state,
                    "issues": issues,
                    "checklist": report["checklist"],
                    "acknowledged": report["acknowledged"],
                    "enabled": enabled,
                    "models": usable_models_count,
                    "routes": routes_count,
                    "queue": { "active": active, "waiting": waiting },
                },
                "notices": unread_notices,
                "server": { "platform": platform, "mode": "desktop" },
                "version": env!("CARGO_PKG_VERSION"),
                "label": "v2-Rust",
                "runtime": "native-rust",
                "routeInfo": Value::Object(route_info),
                "backup": backup_routes,
                "spread": spread_routes,
                "checks": super::native_probe_routes::progress(),
                "vpn": live_vpn,
                "mcp": state.mcp.snapshot(),
                "uptime": state.backend.started.elapsed().as_secs(),
            })))
        }
        (&Method::POST, "/admin/providers/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = admin_crud::delete_provider(&mut settings, id) {
                return Some(bad_req(e));
            }
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            state.models.remove_provider(id);
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/routes") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(obj) = val.as_object() else {
                return Some(bad_req("bad_json"));
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            match admin_crud::upsert_route(&mut settings, obj) {
                Ok(route) => {
                    let id = route.get("id").cloned().unwrap_or(json!(""));
                    if let Some(err) = save_or_500(state, settings) {
                        return Some(err);
                    }
                    Some(ok_json(json!({ "ok": true, "id": id, "route": route })))
                }
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/routes/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = admin_crud::delete_route(&mut settings, id) {
                return Some(bad_req(e));
            }
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/keys/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let saved = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                admin_crud::delete_key(settings, id)
            });
            match saved {
                Ok(Ok(())) => {
                    state.keys.forget(id);
                    Some(ok_json(json!({ "ok": true })))
                }
                Ok(Err("last_key")) => Some(super::direct::json_response(
                    StatusCode::CONFLICT,
                    json!({ "error": "Keep at least one API key" }),
                )),
                Ok(Err(e)) => Some(bad_req(e)),
                Err(_) => Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                )),
            }
        }
        (&Method::POST, "/admin/password") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let current = val.get("current").and_then(Value::as_str).unwrap_or("");
            let next = val.get("next").and_then(Value::as_str).unwrap_or("");
            if next.chars().count() < 12 {
                return Some(bad_req("Use a password of at least 12 characters"));
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if !dashboard_auth::verify_admin_credentials(
                &settings,
                current,
                &state.backend.admin_token,
            ) {
                return Some(super::direct::json_response(
                    StatusCode::FORBIDDEN,
                    json!({ "error": "Current password is incorrect" }),
                ));
            }
            let Ok((salt, hash)) = dashboard_auth::hash_password(next, None) else {
                return Some(bad_req("hash_failed"));
            };
            let epoch = dashboard_auth::bump_epoch(&mut settings);
            if let Some(admin) = settings.get_mut("admin").and_then(Value::as_object_mut) {
                admin.insert("password".into(), json!({ "salt": salt, "hash": hash }));
            }
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            let tok = dashboard_auth::issue_session(
                &state.session_key,
                now + 7 * dashboard_auth::DAY_MS,
                epoch,
            );
            let cookie = dashboard_auth::format_session_cookie(&tok, "/", false, 7 * 86_400);
            let mut resp = ok_json(json!({ "ok": true }));
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, hv);
            }
            Some(resp)
        }
        (&Method::POST, "/admin/signout-all") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let _ = dashboard_auth::bump_epoch(&mut settings);
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            let cookie = dashboard_auth::format_session_cookie("", "/", false, 0);
            let mut resp = ok_json(json!({ "ok": true }));
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, hv);
            }
            Some(resp)
        }
        (&Method::POST, "/admin/accounts") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let Some(acct) = val.get("account").and_then(Value::as_object) else {
                return Some(bad_req("missing_account"));
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = account_store::upsert_account(&mut settings, provider, acct) {
                return Some(bad_req(e));
            }
            let snapshot_for_pool = settings.clone();
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&snapshot_for_pool, provider, pool);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/mcp") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(state.mcp.snapshot_with_settings(&settings)))
        }
        (&Method::POST, "/admin/mcp/servers") => {
            let mut val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            if let Some(obj) = val.as_object_mut() {
                let missing_id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty());
                if missing_id {
                    let short = uuid::Uuid::new_v4().simple().to_string();
                    obj.insert("id".into(), json!(format!("mcp-{}", &short[..8])));
                }
                let id_str = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let missing_name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty());
                if missing_name {
                    let fallback = obj
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&id_str)
                        .to_owned();
                    obj.insert("name".into(), json!(fallback));
                }
                obj.entry("enabled").or_insert(json!(true));
            }
            let Ok(entry) = serde_json::from_value::<McpServerEntry>(val) else {
                return Some(bad_req("invalid_server"));
            };
            let server_id = entry.id.clone();
            state.mcp.upsert_server(entry);
            super::native_net_misc_routes::persist_mcp_servers(state);
            let view = state
                .mcp
                .server_view(&server_id)
                .unwrap_or_else(|| json!({ "id": server_id, "status": { "state": "idle", "calls": 0, "failures": 0, "avgMs": 0, "tools": [] } }));
            Some(ok_json(view))
        }
        (&Method::POST, "/admin/mcp/servers/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            if !state.mcp.remove_server(id) {
                return Some(bad_req("not_found"));
            }
            super::native_net_misc_routes::persist_mcp_servers(state);
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/vpn") => Some(ok_json(state.providers.vpn_status())),
        (&Method::POST, "/admin/vpn/stop") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            match val.get("kind").and_then(Value::as_str).unwrap_or("") {
                "warp" => state.providers.warp.stop(),
                "psiphon" => state.providers.psiphon.stop(),
                "surfshark" => state.providers.surfshark.stop(),
                _ => return Some(bad_req("unknown_vpn")),
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/agent/turns") => {
            let turns = state
                .agent
                .lock()
                .ok()
                .and_then(|j| j.load_turns(None).ok())
                .unwrap_or_default();
            Some(ok_json(json!({ "turns": turns })))
        }
        (&Method::POST, "/admin/agent/trust") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let root = val
                .get("folder")
                .or_else(|| val.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !root.is_empty() {
                if let Ok(mut j) = state.agent.lock() {
                    j.trust_workspace(root);
                }
                if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
                    if let Some(obj) = settings.as_object_mut() {
                        let agent = obj.entry("agent").or_insert_with(|| json!({}));
                        if let Some(ao) = agent.as_object_mut() {
                            let folders = ao.entry("folders").or_insert_with(|| json!([]));
                            if let Some(arr) = folders.as_array_mut()
                                && !arr.iter().any(|f| {
                                    f.as_str() == Some(root)
                                        || f.get("path").and_then(Value::as_str) == Some(root)
                                })
                            {
                                arr.push(json!(root));
                            }
                        }
                    }
                    let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
                }
            }
            Some(ok_json(json!({ "ok": true })))
        }
        _ => super::native_admin_ext::try_handle(state, method, path, body).await,
    }
}
