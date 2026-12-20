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
    settings.as_object_mut().unwrap().insert(key.into(), val);
    save_settings(state, settings)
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
                let _ = snap.take();
                return Some(ok_json(json!({ "ok": true })));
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
                return Some(ok_json(json!({ "ok": true })));
            }
            Some(bad_req("not_found"))
        }
        (&Method::POST, "/admin/mcp/import") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut count = 0usize;
            if let Some(arr) = val.get("servers").and_then(Value::as_array) {
                for item in arr {
                    if let Ok(entry) = serde_json::from_value::<McpServerEntry>(item.clone()) {
                        state.mcp.upsert_server(entry);
                        count += 1;
                    }
                }
            }
            Some(ok_json(json!({ "ok": true, "imported": count })))
        }
        (&Method::POST, "/admin/mcp/test") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        // --- VPN settings / Surfshark keys ---
        (&Method::POST, "/admin/warp/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_section(state, "warp", v))
        }
        (&Method::POST, "/admin/psiphon/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_section(state, "psiphon", v))
        }
        (&Method::POST, "/admin/surfshark/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_section(state, "surfshark", v))
        }
        (&Method::GET, "/admin/surfshark/keys") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let keys = s
                .get("surfshark")
                .and_then(|x| x.get("keys"))
                .cloned()
                .unwrap_or(json!([]));
            Some(ok_json(json!({ "keys": keys })))
        }
        (&Method::POST, "/admin/surfshark/keys/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(arr) = settings
                .get_mut("surfshark")
                .and_then(|x| x.get_mut("keys"))
                .and_then(Value::as_array_mut)
            {
                arr.retain(|k| k.get("id").and_then(Value::as_str) != Some(id));
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/warp/connect")
        | (&Method::POST, "/admin/warp/install")
        | (&Method::POST, "/admin/warp/rotate")
        | (&Method::POST, "/admin/psiphon/connect")
        | (&Method::POST, "/admin/psiphon/renew")
        | (&Method::POST, "/admin/psiphon/update")
        | (&Method::POST, "/admin/surfshark/connect")
        | (&Method::POST, "/admin/surfshark/renew")
        | (&Method::POST, "/admin/surfshark/update") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        // --- Proxies, pool, relays ---
        (&Method::POST, "/admin/proxies/import") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut added = 0usize;
            if let Some(arr) = val.get("proxies").and_then(Value::as_array) {
                for (i, item) in arr.iter().enumerate() {
                    if let Some(u) = item.as_str()
                        && proxy_pool::validate_proxy_url(u).is_ok()
                        && state.proxies.add(format!("px-{i}"), u).is_ok()
                    {
                        added += 1;
                    }
                }
            }
            Some(ok_json(json!({ "ok": true, "imported": added })))
        }
        (&Method::GET, "/admin/proxies/sources") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let src = s.get("proxySources").cloned().unwrap_or(json!([]));
            Some(ok_json(json!({ "sources": src })))
        }
        (&Method::POST, "/admin/proxies/remove")
        | (&Method::POST, "/admin/proxies/scan")
        | (&Method::POST, "/admin/proxies/sources")
        | (&Method::POST, "/admin/proxies/sources/test")
        | (&Method::POST, "/admin/proxies/stop")
        | (&Method::POST, "/admin/proxy/attach")
        | (&Method::POST, "/admin/pool/find")
        | (&Method::POST, "/admin/pool/role")
        | (&Method::POST, "/admin/relays/deploy")
        | (&Method::POST, "/admin/relays/inspect")
        | (&Method::POST, "/admin/relays/remove")
        | (&Method::POST, "/admin/relays/token/forget")
        | (&Method::POST, "/admin/relays/update") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        // --- Misc admin: browser/install, https/renew, probes, request, routes/test, providers/detect ---
        (&Method::GET, "/admin/browser/install") => Some(ok_json(
            json!({ "running": false, "progress": 0, "nativePending": true }),
        )),
        (&Method::POST, "/admin/browser/install")
        | (&Method::POST, "/admin/https/renew")
        | (&Method::POST, "/admin/probe")
        | (&Method::POST, "/admin/probe/provider")
        | (&Method::POST, "/admin/providers/detect")
        | (&Method::GET, "/admin/request")
        | (&Method::POST, "/admin/routes/test") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        _ => None,
    }
}
