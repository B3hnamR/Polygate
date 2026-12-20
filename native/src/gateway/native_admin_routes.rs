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
        (&Method::GET, "/admin/state") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(json!({
                "settings": admin_read::public_settings(&settings),
                "poolCounts": state.providers.pool_counts(now),
                "vpn": state.providers.vpn_status(),
                "mcp": state.mcp.snapshot(),
                "version": env!("CARGO_PKG_VERSION"),
                "label": "v2-Rust",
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
                    if let Some(err) = save_or_500(state, settings) {
                        return Some(err);
                    }
                    Some(ok_json(json!({ "ok": true, "route": route })))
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
        (&Method::POST, "/admin/keys") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let name = val.get("name").and_then(Value::as_str).unwrap_or("");
            let value = val.get("value").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            match admin_crud::create_key(&mut settings, id, name, value) {
                Ok(key) => {
                    if let Some(err) = save_or_500(state, settings) {
                        return Some(err);
                    }
                    Some(ok_json(json!({ "ok": true, "key": key })))
                }
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/keys/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = admin_crud::delete_key(&mut settings, id) {
                return Some(bad_req(e));
            }
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            Some(ok_json(json!({ "ok": true })))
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
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&settings, provider, pool);
            }
            if let Some(err) = save_or_500(state, settings) {
                return Some(err);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/mcp") => Some(ok_json(state.mcp.snapshot())),
        (&Method::POST, "/admin/mcp/servers") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Ok(entry) = serde_json::from_value::<McpServerEntry>(val) else {
                return Some(bad_req("invalid_server"));
            };
            state.mcp.upsert_server(entry);
            Some(ok_json(json!({ "ok": true })))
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
            let root = val.get("path").and_then(Value::as_str).unwrap_or("");
            if let Ok(mut j) = state.agent.lock() {
                j.trust_workspace(root);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        _ => super::native_admin_ext::try_handle(state, method, path, body).await,
    }
}
