//! Native Rust Wave 3 handlers closing the remaining 39 non-Agent React UI endpoints:
//! VPN settings/actions (`warp`, `psiphon`, `surfshark`), proxy pool, relays,
//! MCP server toggle/tools/import/test, probes, request lookup, and browser install.
#![allow(dead_code)]
use super::mcp_hub::McpServerEntry;
use super::native_server::StandaloneState;
use super::proxy_pool;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| bad_req("too_large"))?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| bad_req("bad_json"))
}

fn vpn_resp((st, doc): (u16, Value)) -> Response {
    super::direct::json_response(
        StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY),
        doc,
    )
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn save_settings(state: &StandaloneState, settings: Value) -> Response {
    if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    ok_json(json!({ "ok": true }))
}

fn update_section(state: &StandaloneState, key: &str, val: Value) -> Response {
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let Some(root) = settings.as_object_mut() else {
        return bad_req("corrupt_settings");
    };
    let slot = root.entry(key).or_insert_with(|| json!({}));
    super::native_zai_batch::merge_json(slot, val);
    save_settings(state, settings)
}

pub(super) fn persist_mcp_servers(state: &StandaloneState) {
    if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
        let mut servers = state
            .mcp
            .snapshot()
            .get("servers")
            .cloned()
            .unwrap_or_else(|| json!([]));
        if let Some(arr) = servers.as_array_mut() {
            for item in arr.iter_mut() {
                if let Some(o) = item.as_object_mut() {
                    o.remove("status");
                }
            }
        }
        if let Some(root) = settings.as_object_mut() {
            let mcp = root.entry("mcp").or_insert_with(|| json!({}));
            if let Some(mo) = mcp.as_object_mut() {
                mo.insert("servers".into(), servers);
            }
        }
        let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
    }
}

fn find_server_view(state: &StandaloneState, id: &str) -> Value {
    state.mcp.server_view(id).unwrap_or_else(|| {
        json!({ "id": id, "status": { "state": "off", "calls": 0, "failures": 0, "avgMs": 0, "tools": [] } })
    })
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        // --- MCP server toggle / tools / import / test ---
        (&Method::POST, "/admin/mcp/servers/toggle") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let enabled = val.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let mut snap = state.mcp.snapshot();
            if let Some(arr) = snap.get("servers").and_then(Value::as_array)
                && let Some(found) = arr
                    .iter()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
                && let Ok(mut entry) = serde_json::from_value::<McpServerEntry>(found.clone())
            {
                entry.enabled = enabled;
                state.mcp.upsert_server(entry);
                persist_mcp_servers(state);
                let _ = snap.take();
                return Some(ok_json(find_server_view(state, id)));
            }
            Some(bad_req("not_found"))
        }
        (&Method::POST, "/admin/mcp/servers/tools") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let disabled: Vec<String> = val
                .get("disabledTools")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let snap = state.mcp.snapshot();
            if let Some(arr) = snap.get("servers").and_then(Value::as_array)
                && let Some(found) = arr
                    .iter()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
                && let Ok(mut entry) = serde_json::from_value::<McpServerEntry>(found.clone())
            {
                entry.disabled_tools = disabled;
                state.mcp.upsert_server(entry);
                persist_mcp_servers(state);
                return Some(ok_json(find_server_view(state, id)));
            }
            Some(bad_req("not_found"))
        }
        (&Method::POST, "/admin/mcp/import") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut added: Vec<String> = Vec::new();
            let mut skipped: Vec<Value> = Vec::new();
            if let Some(cfg_str) = val.get("config").and_then(Value::as_str) {
                match serde_json::from_str::<Value>(cfg_str) {
                    Ok(doc) => {
                        let map = doc
                            .get("mcpServers")
                            .or_else(|| doc.get("mcp"))
                            .or_else(|| doc.get("servers"))
                            .and_then(Value::as_object)
                            .or_else(|| doc.as_object());
                        if let Some(entries) = map {
                            for (name, spec) in entries {
                                let url = spec.get("url").and_then(Value::as_str).filter(|s| !s.is_empty());
                                let cmd = spec.get("command").and_then(Value::as_str).filter(|s| !s.is_empty());
                                if url.is_some() || cmd.is_some() {
                                    let mut obj = spec.clone();
                                    if let Some(m) = obj.as_object_mut() {
                                        m.insert("id".into(), json!(name));
                                        m.entry("name").or_insert(json!(name));
                                        m.entry("enabled").or_insert(json!(true));
                                    }
                                    if let Ok(entry) = serde_json::from_value::<McpServerEntry>(obj) {
                                        state.mcp.upsert_server(entry);
                                        added.push(name.clone());
                                    } else {
                                        skipped.push(json!({ "name": name, "reason": "invalid_entry" }));
                                    }
                                } else {
                                    skipped.push(json!({ "name": name, "reason": "missing_endpoint" }));
                                }
                            }
                        }
                    }
                    Err(_) => return Some(bad_req("Invalid JSON configuration")),
                }
            } else if let Some(arr) = val.get("servers").and_then(Value::as_array) {
                for item in arr {
                    if let Ok(entry) = serde_json::from_value::<McpServerEntry>(item.clone()) {
                        let name = entry.id.clone();
                        state.mcp.upsert_server(entry);
                        added.push(name);
                    }
                }
            }
            if !added.is_empty() {
                persist_mcp_servers(state);
            }
            Some(ok_json(json!({
                "ok": true,
                "imported": added.len(),
                "added": added,
                "skipped": skipped,
            })))
        }
        (&Method::POST, "/admin/mcp/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let saved = val["id"].as_str().and_then(|id| state.mcp.server_entry(id));
            let url = val["url"].as_str().filter(|s| !s.trim().is_empty())
                .or_else(|| saved.as_ref()?.url.as_deref());
            let pin = val["routeId"].as_str().or_else(|| saved.as_ref()?.route_id.as_deref());
            let client = match super::mcp_exit::client(state, url, pin) {
                Ok(client) => client,
                Err(message) => return Some(bad_req(&message)),
            };
            match super::native_mcp_client::probe_server(&client, &state.mcp, &val)
                .await
            {
                Ok(doc) => Some(ok_json(doc)),
                Err(msg) => Some(bad_req(msg)),
            }
        }
        // --- VPN settings / Surfshark keys ---
        (&Method::POST, "/admin/warp/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(vpn_resp(super::native_warp::apply_settings(state, v)))
        }
        (&Method::POST, "/admin/psiphon/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(vpn_resp(super::native_psiphon::apply_settings(state, v)))
        }
        (&Method::POST, "/admin/surfshark/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(vpn_resp(super::native_surfshark::apply_settings(state, v)))
        }
        (&Method::GET, "/admin/surfshark/keys")
        | (&Method::POST, "/admin/surfshark/keys")
        | (&Method::POST, "/admin/surfshark/keys/remove") => {
            super::native_proxy_routes::try_handle(state, method, path, body).await
        }
        (&Method::POST, "/admin/warp/connect") => {
            Some(vpn_resp(super::native_warp::connect(state, false).await))
        }
        (&Method::POST, "/admin/psiphon/connect") => {
            Some(vpn_resp(super::native_psiphon::connect(state).await))
        }
        (&Method::POST, "/admin/surfshark/connect") => {
            Some(vpn_resp(super::native_surfshark::connect(state).await))
        }
        (&Method::POST, "/admin/warp/install") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let cfg_p = s.pointer("/warp/helperPath").and_then(Value::as_str);
            let binary = super::native_vpn_live::binary_name("warp");
            Some(match super::native_vpn_common::find_usque(cfg_p) {
                Some(p) => {
                    let mut doc = super::native_warp::status(&s);
                    if let Some(o) = doc.as_object_mut() {
                        o.insert("ok".into(), json!(true));
                        o.insert("installed".into(), json!(true));
                        o.insert("path".into(), json!(p.to_string_lossy()));
                        o.insert("binary".into(), json!(binary));
                    }
                    ok_json(doc)
                }
                None => vpn_resp((
                    503,
                    json!({ "ok": false, "installed": false, "binary": binary, "error": format!("{binary} is not installed on this machine") }),
                )),
            })
        }
        (&Method::POST, "/admin/warp/rotate") => {
            Some(vpn_resp(super::native_warp::rotate(state).await))
        }
        (&Method::POST, "/admin/psiphon/renew") => {
            let v = read_json(body).await.unwrap_or(json!({}));
            let reg = v.get("region").and_then(Value::as_str).unwrap_or("");
            Some(vpn_resp(super::native_psiphon::renew(state, reg).await))
        }
        (&Method::POST, "/admin/surfshark/renew") => {
            let v = read_json(body).await.unwrap_or(json!({}));
            let reg = v.get("region").and_then(Value::as_str).unwrap_or("");
            Some(vpn_resp(super::native_surfshark::renew(state, reg).await))
        }
        (&Method::POST, "/admin/psiphon/update") => {
            Some(vpn_resp(super::native_psiphon::update_nodes(state).await))
        }
        (&Method::POST, "/admin/surfshark/update") => {
            Some(vpn_resp(super::native_surfshark::update_servers(state).await))
        }
        (&Method::GET, "/admin/surfshark/opencode-pool/status")
        | (&Method::POST, "/admin/surfshark/opencode-pool/toggle")
        | (&Method::POST, "/admin/surfshark/opencode-pool/rotate")
        | (&Method::POST, "/admin/surfshark/opencode-pool/rescan")
        | (&Method::POST, "/admin/surfshark/opencode-pool/retry") => {
            super::surfshark_opencode_pool::try_handle(state, method, path, body).await
        }
        (&Method::GET, "/admin/psiphon/opencode-pool/status")
        | (&Method::POST, "/admin/psiphon/opencode-pool/toggle")
        | (&Method::POST, "/admin/psiphon/opencode-pool/rotate")
        | (&Method::POST, "/admin/psiphon/opencode-pool/rescan")
        | (&Method::POST, "/admin/psiphon/opencode-pool/retry") => {
            super::psiphon_opencode_pool::try_handle(state, method, path, body).await
        }
        // --- Proxies, pool, relays ---
        (&Method::POST, "/admin/proxies/import")
        | (&Method::GET, "/admin/proxies/sources")
        | (&Method::POST, "/admin/proxies/remove")
        | (&Method::POST, "/admin/proxies/sources")
        | (&Method::POST, "/admin/proxies/sources/test") => {
            super::native_proxy_routes::try_handle(state, method, path, body).await
        }
        (&Method::POST, "/admin/proxies/scan") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let provider = val
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("none");
            let select = val.get("select").and_then(Value::as_bool).unwrap_or(false);
            Some(ok_json(super::native_proxy_scan::start_alive_scan(
                state, provider, select,
            )))
        }
        (&Method::POST, "/admin/relays/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (status, doc) = super::native_vpn_live::handle_relay_remove(state, val).await;
            Some(super::direct::json_response(status, doc))
        }
        (&Method::POST, "/admin/relays/token/forget") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let platform = val.get("platform").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            for field in ["deployTokens", "deployAccounts"] {
                if let Some(obj) = settings.get_mut(field).and_then(Value::as_object_mut) {
                    if platform.is_empty() {
                        obj.clear();
                    } else {
                        obj.remove(platform);
                    }
                }
            }
            Some(save_settings(state, settings))
        }

        (&Method::POST, "/admin/proxies/stop") => {
            Some(ok_json(super::native_proxy_scan::stop_scan()))
        }
        (&Method::POST, "/admin/pool/find") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let select = val.get("select").and_then(Value::as_bool).unwrap_or(false);
            Some(ok_json(super::native_proxy_scan::start_opencode_test(
                state,
                true,
                true,
                Some(select),
                None,
            )))
        }
        (&Method::POST, "/admin/pool/role") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let select = val.get("select").and_then(Value::as_bool).unwrap_or(false);
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(root) = settings.as_object_mut() {
                let current = root
                    .get("routeId")
                    .and_then(Value::as_str)
                    .unwrap_or("direct")
                    .to_owned();
                if select {
                    if current != "proxy-pool" {
                        root.insert("previousRouteId".into(), json!(current));
                    }
                    root.insert("routeId".into(), json!("proxy-pool"));
                } else {
                    let prev = root
                        .remove("previousRouteId")
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .filter(|s| !s.is_empty() && s != "proxy-pool")
                        .unwrap_or_else(|| "direct".to_owned());
                    root.insert("routeId".into(), json!(prev));
                }
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/proxy/attach") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut urls: Vec<String> = Vec::new();
            if let Some(u) = val.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                urls.push(u.to_owned());
            }
            if let Some(arr) = val.get("urls").and_then(Value::as_array) {
                for item in arr {
                    if let Some(u) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        urls.push(u.to_owned());
                    }
                }
            }
            let mut added = 0usize;
            let offset = state.proxies.total_count();
            for (i, u) in urls.iter().enumerate() {
                if proxy_pool::validate_proxy_url(u).is_ok()
                    && state.proxies.add(format!("px-{}", offset + i), u).is_ok()
                {
                    added += 1;
                }
            }
            let select = val.get("select").and_then(Value::as_bool) == Some(true);
            let mode = match super::native_proxy_scan::attach_pool_route(
                &state.backend.state_dir,
                (!urls.is_empty()).then_some(urls.as_slice()),
                state.proxies.total_count(),
                select,
            ) {
                Ok(m) => m,
                Err(e) => return Some(bad_req(e)),
            };
            if added > 0 {
                let _ = state
                    .proxies
                    .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
            }
            Some(ok_json(json!({
                "ok": true,
                "attached": true,
                "added": added,
                "selected": if mode == "selected" { urls.len() } else { state.proxies.total_count() },
                "mode": mode,
                "total": state.proxies.total_count(),
            })))
        }
        (&Method::POST, "/admin/relays/inspect") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            if val.get("platform").and_then(Value::as_str) == Some("vercel") {
                let settings =
                    crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
                let use_saved = val.get("useSaved").and_then(Value::as_bool) == Some(true);
                let token = if use_saved {
                    settings
                        .get("deployTokens")
                        .and_then(|m| m.get("vercel"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned()
                } else {
                    val.get("token")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned()
                };
                let team_id = val.get("teamId").and_then(Value::as_str);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let exit = super::native_vpn_live::deploy_exit(state, &settings, now);
                return match super::native_relay_deploy::inspect_vercel(
                    &state.backend.client,
                    exit,
                    &super::native_relay_deploy::Endpoints::default(),
                    &token,
                    team_id,
                )
                .await
                {
                    Ok(plan) => Some(ok_json(plan)),
                    Err((st, msg)) => Some(super::direct::json_response(
                        StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY),
                        json!({ "ok": false, "error": msg }),
                    )),
                };
            }
            Some(bad_req("Only Vercel accounts can be inspected"))
        }
        (&Method::POST, "/admin/relays/deploy") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (status, doc) = super::native_vpn_live::handle_relay_deploy(state, val).await;
            Some(super::direct::json_response(status, doc))
        }
        (&Method::POST, "/admin/relays/update") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (status, doc) = super::native_vpn_live::handle_relay_update(state, val).await;
            Some(super::direct::json_response(status, doc))
        }
        // --- Misc admin: browser/install, https/renew, probes, request, routes/test, providers/detect ---
        (&Method::GET, "/admin/browser/install") => {
            let spec = crate::desktop::chromium::resolve_spec(
                None,
                std::env::consts::OS,
                std::env::consts::ARCH,
            )
            .ok();
            Some(ok_json(json!({
                "running": false,
                "progress": 0,
                "revision": spec.as_ref().map(|s| s.revision.clone()),
                "version": spec.as_ref().map(|s| s.version.clone()),
                "platform": spec.as_ref().map(|s| s.platform),
                "url": spec.as_ref().map(|s| s.url.clone()),
            })))
        }
        (&Method::POST, "/admin/routes/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) = super::native_route_test::handle(state, &val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::POST, "/admin/probe") | (&Method::POST, "/admin/probe/provider") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(super::native_probe_routes::handle(state, path, &val).await)
        }
        (&Method::POST, "/admin/browser/install") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let spec = match crate::desktop::chromium::resolve_spec(
                None,
                std::env::consts::OS,
                std::env::consts::ARCH,
            ) {
                Ok(s) => s,
                Err(e) => return Some(bad_req(&e)),
            };
            if val.get("download").and_then(Value::as_bool) != Some(true) {
                return Some(ok_json(json!({
                    "ok": true,
                    "running": false,
                    "revision": spec.revision,
                    "version": spec.version,
                    "platform": spec.platform,
                    "url": spec.url,
                })));
            }
            let install_dir = state
                .backend
                .state_dir
                .parent()
                .unwrap_or(&state.backend.state_dir)
                .join("browser");
            match crate::desktop::chromium::install_chromium(
                &state.backend.client,
                &install_dir,
                &spec,
                val.get("force").and_then(Value::as_bool).unwrap_or(false),
            )
            .await
            {
                Ok(path) => Some(ok_json(json!({
                    "ok": true,
                    "installed": true,
                    "path": path.to_string_lossy(),
                    "revision": spec.revision,
                    "version": spec.version,
                }))),
                Err(e) => Some(ok_json(json!({ "ok": false, "error": e }))),
            }
        }
        (&Method::POST, "/admin/providers/detect") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let base_url = val.get("baseUrl").and_then(Value::as_str).unwrap_or("");
            let api_key = val.get("apiKey").and_then(Value::as_str);
            if base_url.is_empty() {
                return Some(bad_req("missing_url"));
            }
            let url = format!("{}/models", base_url.trim_end_matches('/'));
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let route_id = val.get("routeId").and_then(Value::as_str);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let (_, exit) = match super::native_exit_resolver::resolve_scoped_exit(
                &settings,
                route_id,
                &state.proxies,
                now,
                super::native_exit_resolver::catalog_scope(&settings, val["providerId"].as_str().unwrap_or("")),
            ) {
                Ok(pair) => pair,
                Err(e) => return Some(ok_json(json!({ "ok": false, "error": e, "models": [] }))),
            };
            let mut req = match super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &url,
            ) {
                Ok(r) => r,
                Err(e) => return Some(ok_json(json!({ "ok": false, "error": e, "models": [] }))),
            };
            let prov_id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let real_key = if api_key == Some("••••••••") && !prov_id.is_empty() {
                settings.get("providers").and_then(Value::as_array).and_then(|arr| {
                    arr.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(prov_id))
                        .and_then(|p| p.get("apiKey").and_then(Value::as_str))
                })
            } else {
                api_key
            };
            if let Some(k) = real_key.filter(|s| !s.is_empty() && *s != "••••••••") {
                req = req.bearer_auth(k);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    let doc: Value = resp.json().await.unwrap_or(json!({}));
                    let models: Vec<String> = doc
                        .get("data")
                        .or_else(|| doc.get("models"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| e.get("id").and_then(Value::as_str).or_else(|| e.as_str()).map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(ok_json(json!({ "ok": true, "models": models })))
                }
                Ok(resp) => Some(ok_json(json!({
                    "ok": false,
                    "error": format!("HTTP {}", resp.status().as_u16()),
                    "models": [],
                }))),
                Err(e) => Some(ok_json(
                    json!({ "ok": false, "error": e.to_string(), "models": [] }),
                )),
            }
        }
        (&Method::POST, "/admin/https/renew") => {
            let (code, body) = super::native_acme::renew_from_settings(
                &state.backend.client,
                &state.backend.state_dir,
            )
            .await;
            if code == 200 && body.get("ok").and_then(Value::as_bool) == Some(true) {
                let _ = super::native_tls_server::reload_registered(&state.backend.state_dir).await;
            }
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            Some(super::direct::json_response(status, body))
        }
        _ => super::native_extra_vpn_routes::try_handle(state, method, path, body).await,
    }
}
