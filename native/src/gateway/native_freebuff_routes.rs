//! Isolated native Rust handlers for the Freebuff workspace (`/admin/freebuff/*`).
//! Strictly reads/writes `settings.freebuff` and `state.providers.freebuff`.
#![allow(dead_code)]
use super::account_store;
use super::native_provider_snapshots::{freebuff_snapshot, merge_snapshot, probe_freebuff_accounts};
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
            let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
            let exists = settings
                .get("freebuff")
                .and_then(|f| f.get("accounts"))
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|a| a.get("id").and_then(Value::as_str) == Some(id)));
            if !exists {
                return Some(super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "account_not_found" }),
                ));
            }
            if let Err(e) = account_store::upsert_account(&mut settings, "freebuff", obj) {
                return Some(bad_req(e));
            }
            let snap = settings.clone();
            let resp = save_settings(state, settings);
            if resp.status() == StatusCode::OK {
                account_store::sync_into_pool(&snap, "freebuff", &state.providers.freebuff.pool);
            }
            Some(resp)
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
            let mut found = false;
            if let Some(arr) = settings
                .get_mut("freebuff")
                .and_then(|f| f.get_mut("accounts"))
                .and_then(Value::as_array_mut)
                && let Some(acct) = arr
                    .iter_mut()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                    .and_then(Value::as_object_mut)
            {
                found = true;
                acct.insert("sessionStatus".into(), json!("ended"));
                acct.remove("sessionId");
                acct.remove("sessionExpiresAt");
            }
            if !found {
                return Some(super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "account_not_found" }),
                ));
            }
            let snap = settings.clone();
            let resp = save_settings(state, settings);
            if resp.status() == StatusCode::OK {
                account_store::sync_into_pool(&snap, "freebuff", &state.providers.freebuff.pool);
            }
            Some(resp)
        }
        (&Method::GET, "/admin/freebuff/account/session") => Some(ok_json(json!({
            "ready": state.providers.freebuff.pool.ready_count(now),
            "total": state.providers.freebuff.pool.total_count(),
        }))),
        (&Method::POST, "/admin/freebuff/account/session") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let action = val.get("action").and_then(Value::as_str).unwrap_or("");
            if !matches!(action, "renew" | "takeover" | "reuse" | "release") {
                return Some(bad_req(
                    "session action must be renew, takeover, reuse, or release",
                ));
            }
            if action == "takeover"
                && val
                    .get("takeoverInstanceId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
            {
                return Some(bad_req("takeoverInstanceId is required"));
            }
            let Some(settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let acct = settings
                .pointer("/freebuff/accounts")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(id)));
            let Some(acct) = acct else {
                return Some(super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "account_not_found" }),
                ));
            };
            if acct.get("kind").and_then(Value::as_str) != Some("bearer") {
                return Some(bad_req("Session controls apply only to Bearer PAT accounts"));
            }
            let token = acct.get("token").and_then(Value::as_str).unwrap_or("");
            let base = settings
                .pointer("/freebuff/baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://www.codebuff.com")
                .trim_end_matches('/');
            let route_id = settings.pointer("/freebuff/routeId").and_then(Value::as_str);
            let exit = match super::native_exit_resolver::resolve_exit(
                &settings,
                route_id,
                &state.proxies,
                now,
            ) {
                Ok((_, e)) => e,
                Err(e) => return Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": e }))),
            };
            let (method_req, ep, payload) = match action {
                "renew" => (
                    reqwest::Method::POST,
                    "/api/v1/freebuff/session",
                    Some(json!({ "model": val.get("model").and_then(Value::as_str).unwrap_or("deepseek/deepseek-v4-flash") })),
                ),
                "takeover" => (
                    reqwest::Method::POST,
                    "/api/v1/freebuff/session",
                    Some(json!({
                        "model": val.get("model").and_then(Value::as_str).unwrap_or("deepseek/deepseek-v4-flash"),
                        "takeoverInstanceId": val.get("takeoverInstanceId").and_then(Value::as_str).unwrap_or("").trim(),
                    })),
                ),
                "reuse" => (reqwest::Method::POST, "/api/v1/freebuff/session/reuse", Some(json!({}))),
                _ => (reqwest::Method::DELETE, "/api/v1/freebuff/session", None),
            };
            let Ok(mut req) = super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                method_req,
                &format!("{base}{ep}"),
            ) else {
                return Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "request_build_failed" })));
            };
            req = req
                .bearer_auth(token)
                .header("x-codebuff-api-key", token)
                .timeout(std::time::Duration::from_secs(20));
            if let Some(p) = payload {
                req = req.json(&p);
            }
            match req.send().await {
                Ok(resp) => {
                    let st = resp.status().as_u16();
                    let data: Value = resp.json().await.unwrap_or(json!({}));
                    Some(super::direct::json_response(
                        if st < 400 { StatusCode::OK } else { StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY) },
                        json!({
                            "ok": st < 400,
                            "action": action,
                            "instanceId": data.get("instanceId").cloned().unwrap_or(Value::Null),
                            "session": data,
                        }),
                    ))
                }
                Err(e) => Some(super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "ok": false, "error": e.to_string() }),
                )),
            }
        }
        (&Method::POST, "/admin/freebuff/ads/policy") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            if let Some(id) = v.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
                let token = settings
                    .pointer("/freebuff/accounts")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(id)))
                    .and_then(|a| a.get("token"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if token.is_empty() {
                    return Some(bad_req("No matching Freebuff bearer account found"));
                }
                let base = settings
                    .pointer("/freebuff/baseUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("https://www.codebuff.com")
                    .trim_end_matches('/');
                let route_id = settings.pointer("/freebuff/routeId").and_then(Value::as_str);
                let Ok((_, exit)) = super::native_exit_resolver::resolve_exit(&settings, route_id, &state.proxies, now) else {
                    return Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "route_unavailable" })));
                };
                let Ok(req) = super::native_exit_resolver::request_for_exit(
                    &state.backend.client,
                    &exit,
                    reqwest::Method::GET,
                    &format!("{base}/api/v1/ads/policy"),
                ) else {
                    return Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "request_build_failed" })));
                };
                return match req.bearer_auth(token).header("x-codebuff-api-key", token).timeout(std::time::Duration::from_secs(12)).send().await {
                    Ok(resp) if resp.status().is_success() => {
                        let policy: Value = resp.json().await.unwrap_or(json!({}));
                        let pol_copy = policy.clone();
                        let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
                            if let Some(root) = s.as_object_mut() {
                                let fb = root.entry("freebuff").or_insert_with(|| json!({}));
                                if let Some(obj) = fb.as_object_mut() {
                                    obj.insert("adsPolicy".into(), pol_copy);
                                    obj.insert("adsPolicyAt".into(), json!(now));
                                }
                            }
                            Ok::<_, ()>(())
                        });
                        Some(ok_json(json!({ "ok": true, "policy": policy })))
                    }
                    Ok(resp) => Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": format!("HTTP {}", resp.status().as_u16()) }))),
                    Err(e) => Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": e.to_string() }))),
                };
            }
            Some(update_freebuff_section(state, "adsPolicy", v))
        }
        (&Method::POST, "/admin/freebuff/ad-refresh") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let acct = settings
                .get("freebuff")
                .and_then(|f| f.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|a| {
                        if id.is_empty() {
                            a.get("kind").and_then(Value::as_str) == Some("bearer")
                                && a.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                        } else {
                            a.get("id").and_then(Value::as_str) == Some(id)
                        }
                    })
                });
            let Some(acct) = acct else {
                return Some(bad_req("No matching Freebuff bearer account found"));
            };
            if acct.get("kind").and_then(Value::as_str) != Some("bearer") {
                return Some(bad_req("Ad refresh applies only to Bearer PAT accounts"));
            }
            let token = acct.get("token").and_then(Value::as_str).unwrap_or("");
            let base = settings
                .get("freebuff")
                .and_then(|f| f.get("baseUrl"))
                .and_then(Value::as_str)
                .unwrap_or("https://www.codebuff.com")
                .trim_end_matches('/');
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
            let ad_url = format!("{base}/api/v1/ads");
            let req = match super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::POST,
                &ad_url,
            ) {
                Ok(r) => r,
                Err(e) => return Some(ok_json(json!({ "ok": false, "error": e }))),
            };
            let payload = json!({
                "messages": [
                    { "role": "user", "content": "build me a web app from this prompt: hi" },
                    { "role": "user", "content": "continue" }
                ],
                "sessionId": format!("gateway-ad-{}", uuid::Uuid::new_v4()),
                "surface": "cli_chat",
                "placementIds": ["Desktop-Below-Chat"],
                "adSequenceId": format!("agent:{}", uuid::Uuid::new_v4().simple()),
            });
            let Ok(resp) = req
                .bearer_auth(token)
                .timeout(std::time::Duration::from_secs(10))
                .json(&payload)
                .send()
                .await
            else {
                return Some(ok_json(
                    json!({ "ok": false, "error": "ad_auction_failed" }),
                ));
            };
            if !resp.status().is_success() {
                return Some(ok_json(json!({
                    "ok": false,
                    "error": format!("ad auction HTTP {}", resp.status().as_u16()),
                })));
            }
            let doc: Value = resp.json().await.unwrap_or(json!({}));
            let imp_url = doc
                .get("ads")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|ad| ad.get("imp_url").or_else(|| ad.get("impUrl")))
                .and_then(Value::as_str);
            let Some(imp_url) = imp_url else {
                return Some(ok_json(json!({ "ok": false })));
            };
            let imp_endpoint = format!("{base}/api/v1/ads/impression");
            let ok = match super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::POST,
                &imp_endpoint,
            ) {
                Ok(r) => r
                    .bearer_auth(token)
                    .timeout(std::time::Duration::from_secs(10))
                    .json(&json!({ "impUrl": imp_url, "mode": "desktop" }))
                    .send()
                    .await
                    .is_ok_and(|res| res.status().is_success()),
                Err(_) => false,
            };
            Some(ok_json(json!({ "ok": ok })))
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
                        let settings = crate::storage::load_settings(&state.backend.state_dir)
                            .unwrap_or(json!({}));
                        Some(ok_json(merge_snapshot(
                            freebuff_snapshot(state, &settings),
                            json!({ "ok": true }),
                        )))
                    }
                    Err(e) => Some(ok_json(json!({ "ok": false, "error": e }))),
                };
            }
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &settings),
                json!({ "ok": true }),
            )))
        }
        (&Method::POST, "/admin/freebuff/device-worker/stop") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &settings),
                json!({ "ok": true, "running": false }),
            )))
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
            let snap = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "ok": false, "error": "save_failed" }),
                ));
            }
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &snap),
                json!({
                    "ok": true,
                    "rotated": true,
                    "publicKey": pub_hex,
                    "rotatedAt": now,
                }),
            )))
        }
        (&Method::POST, "/admin/freebuff/device-worker/derive") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let raw_cwd = val
                .get("cwd")
                .and_then(Value::as_str)
                .or_else(|| {
                    settings
                        .get("freebuff")
                        .and_then(|f| f.get("deviceWorker"))
                        .and_then(|d| d.get("cwd"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("")
                .trim();
            let path = std::path::Path::new(raw_cwd);
            if raw_cwd.is_empty() || !path.is_absolute() || !path.is_dir() {
                return Some(bad_req(
                    "Sandbox Folder (cwd) must be an existing absolute directory path",
                ));
            }
            let canon = std::fs::canonicalize(path)
                .unwrap_or_else(|_| path.to_path_buf())
                .to_string_lossy()
                .into_owned();
            let install_id = val
                .get("installId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let api_host = val
                .get("apiBase")
                .and_then(Value::as_str)
                .or_else(|| {
                    settings
                        .get("freebuff")
                        .and_then(|f| f.get("baseUrl"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("https://www.codebuff.com")
                .trim_end_matches('/');
            let acct_key = val
                .get("bearerAccountId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("polygate-default");
            let sum = ring::digest::digest(
                &ring::digest::SHA256,
                format!("{api_host}|{acct_key}|{install_id}|{canon}").as_bytes(),
            );
            let binding_id: String = sum.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            Some(ok_json(json!({
                "ok": true,
                "derived": {
                    "cwd": canon,
                    "deviceId": install_id,
                    "installId": install_id,
                    "bindingId": binding_id,
                }
            })))
        }
        (&Method::POST, "/admin/freebuff/device-worker/start") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let cfg = settings
                .get("freebuff")
                .and_then(|f| f.get("deviceWorker"))
                .cloned()
                .unwrap_or(json!({}));
            let cwd = cfg.get("cwd").and_then(Value::as_str).unwrap_or("").trim();
            if cwd.is_empty() || !std::path::Path::new(cwd).is_dir() {
                return Some(bad_req(
                    "Configure an existing absolute Sandbox Folder (cwd) before starting the device worker",
                ));
            }
            if state.providers.freebuff.pool.total_count() == 0 {
                return Some(bad_req(
                    "Add an enabled Freebuff Bearer PAT account before starting the device worker",
                ));
            }
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &settings),
                json!({
                    "ok": true,
                    "status": { "running": false, "configured": true, "cwd": cwd },
                }),
            )))
        }
        (&Method::GET, "/admin/freebuff/login/status") => {
            Some(ok_json(json!({ "login": state.providers.freebuff_login.status() })))
        }
        (&Method::POST, "/admin/freebuff/login/cancel") => {
            let cancel = state.providers.freebuff_login.cancel();
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &settings),
                cancel,
            )))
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
            let started = state
                .providers
                .freebuff_login
                .start(
                    &state.backend.client,
                    exit,
                    base,
                    state.backend.state_dir.clone(),
                    state.providers.freebuff.pool.clone(),
                )
                .await;
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &settings),
                started,
            )))
        }
        (&Method::POST, "/admin/freebuff/probe") | (&Method::POST, "/admin/freebuff/probe-all") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let target_id = val
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            Some(ok_json(probe_freebuff_accounts(state, target_id, now).await))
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
        (&Method::POST, "/admin/freebuff/proposals") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let ws = val.get("workspace").and_then(Value::as_str).map(str::trim).unwrap_or("");
            let repo = val.get("repo").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if ws.is_empty() && repo.is_empty() {
                return Some(bad_req("workspace or repo parameter is required"));
            }
            let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let token = settings
                .pointer("/freebuff/accounts")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|a| {
                        a.get("kind").and_then(Value::as_str) == Some("bearer")
                            && (id.is_empty() || a.get("id").and_then(Value::as_str) == Some(id))
                    })
                })
                .and_then(|a| a.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if token.is_empty() {
                return Some(bad_req("No matching Freebuff bearer account found"));
            }
            let base = settings
                .pointer("/freebuff/baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://www.codebuff.com")
                .trim_end_matches('/');
            let query = if !ws.is_empty() {
                format!("surface=cli&workspace={}", super::native_relay_deploy::pct_encode(ws))
            } else {
                format!("surface=cli&repo={}", super::native_relay_deploy::pct_encode(repo))
            };
            let route_id = settings.pointer("/freebuff/routeId").and_then(Value::as_str);
            let Ok((_, exit)) = super::native_exit_resolver::resolve_exit(&settings, route_id, &state.proxies, now) else {
                return Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "route_unavailable" })));
            };
            let Ok(req) = super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &format!("{base}/api/v1/ads/proposal?{query}"),
            ) else {
                return Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": "request_build_failed" })));
            };
            match req.bearer_auth(token).header("x-codebuff-api-key", token).timeout(std::time::Duration::from_secs(15)).send().await {
                Ok(resp) if resp.status().is_success() => {
                    let result: Value = resp.json().await.unwrap_or(json!({}));
                    Some(ok_json(json!({ "ok": true, "result": result })))
                }
                Ok(resp) => Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": format!("HTTP {}", resp.status().as_u16()) }))),
                Err(e) => Some(super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "ok": false, "error": e.to_string() }))),
            }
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
        (&Method::POST, "/admin/freebuff/threads") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let acct = s
                .pointer("/freebuff/accounts")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(id)));
            let Some(acct) = acct else {
                return Some(super::direct::json_response(StatusCode::NOT_FOUND, json!({ "error": "account_not_found" })));
            };
            if acct.get("kind").and_then(Value::as_str) != Some("cookie") {
                return Some(bad_req("Threads belong to Web Cookie accounts"));
            }
            let threads = s.pointer("/freebuff/threads").cloned().unwrap_or(json!([]));
            Some(ok_json(json!({ "accountId": id, "threads": threads })))
        }
        (&Method::POST, "/admin/freebuff/threads/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let tid = val
                .get("threadId")
                .or_else(|| val.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if tid.is_empty() {
                return Some(bad_req("threadId is required"));
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(arr) = settings
                .get_mut("freebuff")
                .and_then(|f| f.get_mut("threads"))
                .and_then(Value::as_array_mut)
            {
                arr.retain(|t| t.get("id").and_then(Value::as_str) != Some(tid));
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/freebuff/workspace/clear-pending") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(root) = settings.as_object_mut() {
                let fb = root.entry("freebuff").or_insert_with(|| json!({}));
                if let Some(obj) = fb.as_object_mut() {
                    obj.insert("pending".into(), Value::Null);
                }
            }
            let snap = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &snap),
                json!({ "ok": true }),
            )))
        }
        (&Method::POST, "/admin/freebuff/tools/run") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let tool = val.get("tool").and_then(Value::as_str).unwrap_or("");
            let (http_method, sub_path) = match tool {
                "web-search" => (reqwest::Method::POST, "/api/v1/web-search"),
                "web-fetch" => (reqwest::Method::POST, "/api/v1/web-fetch"),
                "docs-search" => (reqwest::Method::POST, "/api/v1/docs-search"),
                "generate-image" => (reqwest::Method::POST, "/api/v1/generate-image"),
                "title" => (reqwest::Method::POST, "/api/v1/freebuff/title"),
                "quick-status" => (reqwest::Method::POST, "/api/v1/cloud/quick-status"),
                "streak" => (reqwest::Method::GET, "/api/v1/freebuff/streak"),
                "cloud-turns" => (reqwest::Method::POST, "/api/v1/freebuff/cloud-turns"),
                "me" => (reqwest::Method::GET, "/api/v1/me?fields=id,email,discord_id"),
                _ => return Some(bad_req("Unsupported Freebuff hosted tool")),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let token = settings
                .get("freebuff")
                .and_then(|f| f.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|a| {
                        a.get("kind").and_then(Value::as_str) == Some("bearer")
                            && (id.is_empty() || a.get("id").and_then(Value::as_str) == Some(id))
                    })
                })
                .and_then(|a| a.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if token.is_empty() {
                return Some(bad_req("No matching Freebuff bearer account found"));
            }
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
            let base = settings
                .get("freebuff")
                .and_then(|f| f.get("baseUrl"))
                .and_then(Value::as_str)
                .unwrap_or("https://www.codebuff.com")
                .trim_end_matches('/');
            let url = format!("{base}{sub_path}");
            let input = val.get("input").cloned().unwrap_or_else(|| json!({}));
            let is_get = http_method == reqwest::Method::GET;
            let req = match super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                http_method,
                &url,
            ) {
                Ok(r) => r,
                Err(e) => return Some(ok_json(json!({ "ok": false, "error": e }))),
            };
            let mut req = req
                .bearer_auth(token)
                .header("x-codebuff-api-key", token)
                .timeout(std::time::Duration::from_secs(30));
            if !is_get {
                req = req.json(&input);
            }
            match req.send().await
            {
                Ok(resp) if resp.status().is_success() => {
                    let result: Value = resp.json().await.unwrap_or(json!({}));
                    Some(ok_json(
                        json!({ "ok": true, "tool": tool, "result": result }),
                    ))
                }
                Ok(resp) => Some(super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "ok": false, "tool": tool, "error": format!("HTTP {}", resp.status().as_u16()) }),
                )),
                Err(e) => Some(super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "ok": false, "tool": tool, "error": e.to_string() }),
                )),
            }
        }
        (&Method::POST, "/admin/freebuff/workspace/reconcile") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let pending = settings
                .get("freebuff")
                .and_then(|f| f.get("pending"))
                .filter(|v| !v.is_null());
            Some(ok_json(merge_snapshot(
                freebuff_snapshot(state, &settings),
                json!({
                    "ok": true,
                    "result": {
                        "hadPending": pending.is_some(),
                        "reconciled": 0,
                    }
                }),
            )))
        }
        _ => None,
    }
}
