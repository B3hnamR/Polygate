//! Isolated native Rust handlers for the Freebuff workspace (`/admin/freebuff/*`).
//! Strictly reads/writes `settings.freebuff` and `state.providers.freebuff`.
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

fn update_freebuff_section(state: &StandaloneState, key: &str, val: Value) -> Response {
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let Some(root) = settings.as_object_mut() else {
        return bad_req("corrupt_settings");
    };
    let fb = root.entry("freebuff").or_insert_with(|| json!({}));
    if let Some(obj) = fb.as_object_mut() {
        obj.insert(key.to_owned(), val);
    }
    save_settings(state, settings)
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    if !path.starts_with("/admin/freebuff/") {
        return None;
    }
    let now = now_ms();
    match (method, path) {
        (&Method::POST, "/admin/freebuff/account") => {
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
            if let Err(e) = account_store::upsert_account(&mut settings, "freebuff", obj) {
                return Some(bad_req(e));
            }
            account_store::sync_into_pool(&settings, "freebuff", &state.providers.freebuff.pool);
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/freebuff/account/logout") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = account_store::delete_account(&mut settings, "freebuff", id) {
                return Some(bad_req(e));
            }
            account_store::sync_into_pool(&settings, "freebuff", &state.providers.freebuff.pool);
            Some(save_settings(state, settings))
        }
        (&Method::GET, "/admin/freebuff/account/session") => Some(ok_json(json!({
            "ready": state.providers.freebuff.pool.ready_count(now),
            "total": state.providers.freebuff.pool.total_count(),
        }))),
        (&Method::POST, "/admin/freebuff/ads/policy") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_freebuff_section(state, "adsPolicy", v))
        }
        (&Method::POST, "/admin/freebuff/ad-refresh") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::POST, "/admin/freebuff/catalog/refresh") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            if let Some(token) = val
                .get("accessToken")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
            {
                let settings =
                    crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
                let route_id = settings
                    .get("freebuff")
                    .and_then(|f| f.get("routeId"))
                    .and_then(Value::as_str);
                let exit = match super::native_exit_resolver::resolve_exit(
                    &settings,
                    route_id,
                    &state.proxies,
                    now,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => return Some(ok_json(json!({ "ok": false, "error": e }))),
                };
                return match state
                    .providers
                    .freebuff
                    .refresh_catalog_via_exit(&exit, token)
                    .await
                {
                    Ok(models) => {
                        for mid in &models {
                            state.models.upsert(super::model_registry::ModelRecord {
                                id: format!("freebuff/{mid}"),
                                provider_id: "freebuff".to_owned(),
                                upstream_id: mid.clone(),
                                name: mid.clone(),
                                state: super::model_registry::ModelState::Available,
                                priority: 100,
                                ..Default::default()
                            });
                        }
                        Some(ok_json(json!({ "ok": true, "models": models })))
                    }
                    Err(e) => Some(ok_json(json!({ "ok": false, "error": e }))),
                };
            }
            let models = state.providers.freebuff.cached_models();
            Some(ok_json(json!({ "ok": true, "models": models })))
        }
        (&Method::POST, "/admin/freebuff/device-worker/stop") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::POST, "/admin/freebuff/device-key/rotate") => {
            use ring::signature::{Ed25519KeyPair, KeyPair};
            let rng = ring::rand::SystemRandom::new();
            let Ok(pkcs8) = Ed25519KeyPair::generate_pkcs8(&rng) else {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "ok": false, "error": "keygen_failed" }),
                ));
            };
            let Ok(pair) = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()) else {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "ok": false, "error": "keyparse_failed" }),
                ));
            };
            let pub_hex: String = pair
                .public_key()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let priv_hex: String = pkcs8.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(root) = settings.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let fb = root.entry("freebuff").or_insert_with(|| json!({}));
            if let Some(obj) = fb.as_object_mut() {
                obj.insert(
                    "deviceKey".into(),
                    json!({
                        "algorithm": "ed25519",
                        "publicKey": pub_hex,
                        "privatePkcs8Hex": priv_hex,
                        "rotatedAt": now,
                    }),
                );
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "ok": false, "error": "save_failed" }),
                ));
            }
            Some(ok_json(json!({
                "ok": true,
                "rotated": true,
                "publicKey": pub_hex,
                "rotatedAt": now,
            })))
        }
        (&Method::POST, "/admin/freebuff/device-worker/derive")
        | (&Method::POST, "/admin/freebuff/device-worker/start") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::GET, "/admin/freebuff/login/status") => {
            Some(ok_json(state.providers.freebuff_login.status()))
        }
        (&Method::POST, "/admin/freebuff/login/cancel") => {
            Some(ok_json(state.providers.freebuff_login.cancel()))
        }
        (&Method::POST, "/admin/freebuff/login/start") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let prov_route = settings
                .get("freebuff")
                .and_then(|f| f.get("routeId"))
                .and_then(Value::as_str);
            let exit = match super::native_exit_resolver::resolve_exit(
                &settings,
                prov_route,
                &state.proxies,
                now,
            ) {
                Ok((_, e)) => e,
                Err(e) => {
                    return Some(ok_json(
                        json!({ "state": "error", "status": "error", "error": e, "loopbackActive": false }),
                    ));
                }
            };
            let base = settings
                .get("freebuff")
                .and_then(|f| f.get("baseUrl"))
                .and_then(Value::as_str);
            Some(ok_json(
                state
                    .providers
                    .freebuff_login
                    .start(
                        &state.backend.client,
                        exit,
                        base,
                        state.backend.state_dir.clone(),
                        state.providers.freebuff.pool.clone(),
                    )
                    .await,
            ))
        }
        (&Method::POST, "/admin/freebuff/probe") | (&Method::POST, "/admin/freebuff/probe-all") => {
            Some(ok_json(json!({
                "ok": true,
                "ready": state.providers.freebuff.pool.ready_count(now),
                "total": state.providers.freebuff.pool.total_count(),
            })))
        }
        (&Method::GET, "/admin/freebuff/proposals") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let proposals = s
                .get("freebuff")
                .and_then(|f| f.get("proposals"))
                .cloned()
                .unwrap_or(json!([]));
            Some(ok_json(json!({ "proposals": proposals })))
        }
        (&Method::GET, "/admin/freebuff/threads") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let threads = s
                .get("freebuff")
                .and_then(|f| f.get("threads"))
                .cloned()
                .unwrap_or(json!([]));
            Some(ok_json(json!({ "threads": threads })))
        }
        (&Method::POST, "/admin/freebuff/threads/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(arr) = settings
                .get_mut("freebuff")
                .and_then(|f| f.get_mut("threads"))
                .and_then(Value::as_array_mut)
            {
                arr.retain(|t| t.get("id").and_then(Value::as_str) != Some(id));
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/freebuff/workspace/clear-pending") => {
            Some(update_freebuff_section(state, "pending", Value::Null))
        }
        (&Method::POST, "/admin/freebuff/tools/run")
        | (&Method::POST, "/admin/freebuff/workspace/reconcile") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        _ => None,
    }
}
