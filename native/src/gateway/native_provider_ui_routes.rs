//! Native Rust handlers for the 5 isolated provider dashboard workspaces
//! (`zai`, `freebuff`, `deepai`, `qwenwork`, `workbuddy`).
//! Strictly reads/writes each provider's own `settings[kind]` shard and masks secrets.
#![allow(dead_code)]
use super::account_store;
use super::native_provider_import;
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
    serde_json::from_slice(&bytes).map_err(|_| bad_req("bad_json"))
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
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

fn provider_summary(state: &StandaloneState, provider: &str) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = account_store::list_public(&settings, provider).unwrap_or_default();
    let cfg = settings
        .get(provider)
        .and_then(|p| p.get("settings"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let ready = pool_for(state, provider).map_or(0, |p| p.ready_count(now_ms()));
    ok_json(json!({
        "provider": provider,
        "accounts": accounts,
        "settings": cfg,
        "ready": ready,
        "total": accounts.len(),
    }))
}

fn save_provider_settings(state: &StandaloneState, provider: &str, val: Value) -> Response {
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let Some(root) = settings.as_object_mut() else {
        return bad_req("corrupt_settings");
    };
    let section = root.entry(provider).or_insert_with(|| json!({}));
    if let Some(obj) = section.as_object_mut() {
        obj.insert("settings".into(), val);
    }
    if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    ok_json(json!({ "ok": true }))
}

fn mask_mail_secrets(val: &mut Value) {
    const SECRET_KEYS: &[&str] = &[
        "apiKey",
        "inboxSecret",
        "cfToken",
        "cloudflareToken",
        "apiToken",
        "workerSecret",
        "secret",
        "token",
    ];
    match val {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if SECRET_KEYS.contains(&k.as_str()) {
                    if v.as_str().is_some_and(|s| !s.is_empty()) {
                        *v = json!("••••••••");
                    }
                } else {
                    mask_mail_secrets(v);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                mask_mail_secrets(item);
            }
        }
        _ => {}
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::GET, "/admin/zai") => Some(provider_summary(state, "zai")),
        (&Method::GET, "/admin/freebuff") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let accounts = account_store::list_public(&settings, "freebuff").unwrap_or_default();
            let cfg = settings
                .get("freebuff")
                .and_then(|p| p.get("settings"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let ready = state.providers.freebuff.pool.ready_count(now_ms());
            let total = accounts.len();
            let cached_models = state.providers.freebuff.cached_models();
            let pending = settings
                .get("freebuff")
                .and_then(|f| f.get("pending"))
                .cloned()
                .unwrap_or(Value::Null);
            let device_pub = settings
                .get("freebuff")
                .and_then(|f| f.get("deviceKey"))
                .and_then(|d| d.get("publicKey"))
                .and_then(Value::as_str)
                .unwrap_or("");
            Some(ok_json(json!({
                "provider": "freebuff",
                "accounts": accounts,
                "pool": {
                    "total": total,
                    "enabled": total,
                    "ready": ready,
                    "cooling": total.saturating_sub(ready),
                    "cookieCount": 0,
                    "bearerCount": total,
                    "totalFreebucks": 0,
                    "workspaceEnabled": false,
                    "deviceWorkerRunning": false,
                },
                "settings": cfg,
                "models": cached_models,
                "deviceKey": { "publicKey": device_pub, "configured": !device_pub.is_empty() },
                "ads": {
                    "requests": 0,
                    "impressionsConfirmed": 0,
                    "lastError": null,
                },
                "pending": pending,
                "deviceWorker": {
                    "running": false,
                    "state": "stopped",
                    "startedAt": 0,
                    "sessionIdMasked": "",
                    "operationsHandled": 0,
                    "lastEventAt": 0,
                    "lastError": "",
                    "cwd": "",
                },
                "ready": ready,
                "total": total,
            })))
        }
        (&Method::GET, "/admin/deepai") => Some(provider_summary(state, "deepai")),
        (&Method::GET, "/admin/qwenwork/accounts") => Some(provider_summary(state, "qwenwork")),
        (&Method::GET, "/admin/workbuddy/accounts") => Some(provider_summary(state, "workbuddy")),
        (&Method::POST, "/admin/zai/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_provider_settings(state, "zai", v))
        }
        (&Method::POST, "/admin/freebuff/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_provider_settings(state, "freebuff", v))
        }
        (&Method::POST, "/admin/deepai/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_provider_settings(state, "deepai", v))
        }
        (&Method::POST, "/admin/zai/export") | (&Method::POST, "/admin/zai/export-all") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(match account_store::export_accounts(&settings, "zai") {
                Ok(out) => ok_json(out),
                Err(e) => bad_req(e),
            })
        }
        (&Method::POST, "/admin/freebuff/export") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(
                match account_store::export_accounts(&settings, "freebuff") {
                    Ok(out) => ok_json(out),
                    Err(e) => bad_req(e),
                },
            )
        }
        (&Method::POST, "/admin/zai/import")
        | (&Method::POST, "/admin/zai/import-bulk")
        | (&Method::POST, "/admin/freebuff/import") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else {
                "zai"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let raw = val
                .get("raw")
                .or_else(|| val.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let parsed = native_provider_import::parse_bulk_accounts(raw, provider);
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let mut count = 0usize;
            for acct in &parsed.accounts {
                if account_store::upsert_account(&mut settings, provider, acct).is_ok() {
                    count += 1;
                }
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&settings, provider, pool);
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(json!({
                "ok": true,
                "imported": count,
                "skipped": parsed.skipped,
                "duplicates": parsed.duplicates,
            })))
        }
        (&Method::POST, "/admin/zai/remove")
        | (&Method::POST, "/admin/freebuff/remove")
        | (&Method::POST, "/admin/deepai/remove") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else if path.contains("deepai") {
                "deepai"
            } else {
                "zai"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = account_store::delete_account(&mut settings, provider, id) {
                return Some(bad_req(e));
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&settings, provider, pool);
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/freebuff/add") | (&Method::POST, "/admin/deepai/add") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else {
                "deepai"
            };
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
            if let Err(e) = account_store::upsert_account(&mut settings, provider, obj) {
                return Some(bad_req(e));
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&settings, provider, pool);
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/zai/availability")
        | (&Method::GET, "/admin/freebuff/availability")
        | (&Method::GET, "/admin/deepai/availability") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else if path.contains("deepai") {
                "deepai"
            } else {
                "zai"
            };
            let ready = pool_for(state, provider).map_or(0, |p| p.ready_count(now_ms()));
            let total = pool_for(state, provider).map_or(0, |p| p.total_count());
            Some(ok_json(
                json!({ "provider": provider, "ready": ready, "total": total }),
            ))
        }
        (&Method::POST, "/admin/zai/purge-drained") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let mut removed = 0usize;
            if let Some(arr) = settings
                .get_mut("zai")
                .and_then(|z| z.get_mut("accounts"))
                .and_then(Value::as_array_mut)
            {
                let before = arr.len();
                arr.retain(|a| !a.get("exceeded").and_then(Value::as_bool).unwrap_or(false));
                removed = before - arr.len();
            }
            account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(json!({ "ok": true, "removed": removed })))
        }
        (&Method::GET, "/admin/zai/mail") | (&Method::GET, "/admin/qwenwork/mail") => {
            let provider = if path.contains("qwenwork") {
                "qwenwork"
            } else {
                "zai"
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mut mail = settings
                .get(provider)
                .and_then(|p| p.get("mail"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            mask_mail_secrets(&mut mail);
            Some(ok_json(mail))
        }
        _ => {
            if path.starts_with("/admin/zai/") {
                return super::native_zai_routes::try_handle(state, method, path, body).await;
            }
            if path.starts_with("/admin/freebuff/") {
                return super::native_freebuff_routes::try_handle(state, method, path, body).await;
            }
            if path.starts_with("/admin/deepai/")
                || path.starts_with("/admin/qwenwork/")
                || path.starts_with("/admin/workbuddy/")
            {
                return super::native_deepai_qwen_routes::try_handle(state, method, path, body)
                    .await;
            }
            None
        }
    }
}
