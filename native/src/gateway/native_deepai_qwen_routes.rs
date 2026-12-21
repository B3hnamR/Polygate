//! Isolated native Rust handlers for DeepAI (`/admin/deepai/*`) and QwenWork mail/signup
//! (`/admin/qwenwork/*`) workspace endpoints.
#![allow(dead_code)]
use super::account_store;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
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

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    let now = now_ms();
    match (method, path) {
        (&Method::POST, "/admin/deepai/account") => {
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
            if let Err(e) = account_store::upsert_account(&mut settings, "deepai", obj) {
                return Some(bad_req(e));
            }
            account_store::sync_into_pool(&settings, "deepai", &state.providers.deepai.pool);
            Some(save_settings(state, settings))
        }
        (&Method::GET, "/admin/deepai/app-status") => Some(ok_json(json!({
            "ok": true,
            "found": false,
            "accounts": state.providers.deepai.pool.total_count(),
        }))),
        (&Method::GET, "/admin/deepai/usage") => Some(ok_json(json!({
            "ok": true,
            "total": 0,
            "accounts": [],
        }))),
        (&Method::POST, "/admin/deepai/detect-lane")
        | (&Method::POST, "/admin/deepai/import-app") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::POST, "/admin/deepai/login/callback")
        | (&Method::POST, "/admin/deepai/login/cancel")
        | (&Method::POST, "/admin/deepai/login/start")
        | (&Method::GET, "/admin/deepai/login/status") => {
            Some(ok_json(json!({ "status": "idle", "nativePending": true })))
        }
        (&Method::POST, "/admin/deepai/probe") | (&Method::POST, "/admin/deepai/probe-all") => {
            Some(ok_json(json!({
                "ok": true,
                "ready": state.providers.deepai.pool.ready_count(now),
                "total": state.providers.deepai.pool.total_count(),
            })))
        }
        (&Method::GET, "/admin/deepai/routing") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let list = s
                .get("deepai")
                .and_then(|d| d.get("routing"))
                .cloned()
                .unwrap_or(json!([]));
            let count = list.as_array().map_or(0, Vec::len);
            Some(ok_json(json!({
                "running": false,
                "phase": "",
                "sourcesTotal": 0,
                "sourcesDone": 0,
                "candidatesTotal": 0,
                "tested": 0,
                "clean": count,
                "chatVerified": 0,
                "nonProxyErrors": 0,
                "dirty": 0,
                "message": "",
                "routeAttached": false,
                "cleanCount": count,
                "proxies": list,
                "routes": list,
            })))
        }
        (&Method::POST, "/admin/deepai/routing/clear") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let root = settings.as_object_mut().unwrap();
            let deepai = root.entry("deepai").or_insert_with(|| json!({}));
            if let Some(obj) = deepai.as_object_mut() {
                obj.insert("routing".into(), json!([]));
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/deepai/routing/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let target = val.get("url").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(arr) = settings
                .get_mut("deepai")
                .and_then(|d| d.get_mut("routing"))
                .and_then(Value::as_array_mut)
            {
                arr.retain(|item| {
                    item.get("url").and_then(Value::as_str) != Some(target)
                        && item.as_str() != Some(target)
                });
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/deepai/routing/stop") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::POST, "/admin/deepai/routing/fix")
        | (&Method::POST, "/admin/deepai/routing/retest")
        | (&Method::POST, "/admin/deepai/routing/test") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::POST, "/admin/qwenwork/mail/blocked/clear") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let root = settings.as_object_mut().unwrap();
            let qw = root.entry("qwenwork").or_insert_with(|| json!({}));
            if let Some(obj) = qw.as_object_mut() {
                obj.insert("blockedDomains".into(), json!([]));
            }
            Some(save_settings(state, settings))
        }
        (&Method::GET, "/admin/qwenwork/mail/delivery") => Some(ok_json(json!({
            "ok": true,
            "configured": false,
            "domains": [],
        }))),
        (&Method::GET, "/admin/qwenwork/signup") => Some(ok_json(json!({
            "ok": true,
            "running": false,
            "workers": [],
        }))),
        (&Method::POST, "/admin/qwenwork/mail/deploy")
        | (&Method::POST, "/admin/qwenwork/mail/preflight")
        | (&Method::POST, "/admin/qwenwork/mail/route")
        | (&Method::POST, "/admin/qwenwork/mail/test") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        _ => None,
    }
}
