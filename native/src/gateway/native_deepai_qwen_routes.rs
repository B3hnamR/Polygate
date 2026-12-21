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
        (&Method::POST, "/admin/deepai/usage") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let acct = settings
                .get("deepai")
                .and_then(|d| d.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                });
            let Some(acct) = acct else {
                return Some(super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "That DeepAI account is not in the list" }),
                ));
            };
            let api_key = acct
                .get("apiKey")
                .or_else(|| acct.get("accessToken"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if api_key.is_empty() {
                return Some(bad_req("DeepAI account has no API key"));
            }
            let route_id = settings
                .get("deepai")
                .and_then(|d| d.get("routeId"))
                .and_then(Value::as_str);
            let lane = settings
                .get("deepai")
                .and_then(|d| d.get("lane").or_else(|| d.get("detectedLane")))
                .and_then(Value::as_str)
                .unwrap_or("9");
            let exit = match super::native_exit_resolver::resolve_exit(
                &settings,
                route_id,
                &state.proxies,
                now,
            ) {
                Ok((_, e)) => e,
                Err(e) => return Some(ok_json(json!({ "ok": false, "error": e }))),
            };
            Some(
                match state
                    .providers
                    .deepai
                    .fetch_usage_via_exit(&exit, api_key, lane)
                    .await
                {
                    Ok(usage) => ok_json(json!({
                        "account": id,
                        "username": acct.get("name").and_then(Value::as_str).unwrap_or(id),
                        "usage": usage,
                    })),
                    Err(e) => {
                        super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "error": e }))
                    }
                },
            )
        }
        (&Method::POST, "/admin/deepai/detect-lane") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let req_id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let api_key = settings
                .get("deepai")
                .and_then(|d| d.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    if !req_id.is_empty() {
                        arr.iter()
                            .find(|a| a.get("id").and_then(Value::as_str) == Some(req_id))
                    } else {
                        arr.iter()
                            .find(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                    }
                })
                .and_then(|a| {
                    a.get("apiKey")
                        .or_else(|| a.get("accessToken"))
                        .and_then(Value::as_str)
                })
                .map(str::to_owned);
            let Some(api_key) = api_key.filter(|k| !k.is_empty()) else {
                return Some(bad_req(
                    "Add or enable a DeepAI account first to probe the lane version",
                ));
            };
            let route_id = settings
                .get("deepai")
                .and_then(|d| d.get("routeId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let current_lane = settings
                .get("deepai")
                .and_then(|d| d.get("lane").or_else(|| d.get("detectedLane")))
                .and_then(Value::as_str)
                .unwrap_or("9")
                .to_owned();
            let exit = match super::native_exit_resolver::resolve_exit(
                &settings,
                route_id.as_deref(),
                &state.proxies,
                now,
            ) {
                Ok((_, e)) => e,
                Err(e) => return Some(ok_json(json!({ "ok": false, "error": e }))),
            };
            match state
                .providers
                .deepai
                .detect_lane_via_exit(&exit, &api_key, &current_lane)
                .await
            {
                Ok(lane) => {
                    if lane != current_lane
                        && let Some(obj) = settings.as_object_mut().and_then(|r| {
                            r.entry("deepai")
                                .or_insert_with(|| json!({}))
                                .as_object_mut()
                        })
                    {
                        obj.insert("detectedLane".into(), json!(lane));
                    }
                    let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
                    Some(ok_json(json!({ "ok": true, "lane": lane })))
                }
                Err(e) => Some(super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "error": e }),
                )),
            }
        }
        (&Method::POST, "/admin/deepai/import-app") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let explicit = val
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from);
            let mut candidates = Vec::new();
            if let Some(p) = explicit {
                candidates.push(p);
            } else {
                for var in ["T3CODE_HOME", "DEEPAI_CODE_HOME"] {
                    if let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                        let b = std::path::PathBuf::from(base);
                        for sub in [".", "userdata/secrets", "secrets", "dev"] {
                            candidates.push(b.join(sub).join("deepai-account.bin"));
                        }
                    }
                }
                if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
                    let b = std::path::PathBuf::from(home).join(".deepai-code");
                    for sub in [".", "userdata/secrets", "secrets", "dev"] {
                        candidates.push(b.join(sub).join("deepai-account.bin"));
                    }
                }
                if let Some(app) = std::env::var_os("APPDATA") {
                    candidates.push(
                        std::path::PathBuf::from(app)
                            .join("DeepAI Code")
                            .join("deepai-account.bin"),
                    );
                }
            }
            let Some(file) = candidates.into_iter().find(|p| p.is_file()) else {
                return Some(super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "DeepAI desktop credentials were not found on this machine." }),
                ));
            };
            let Ok(raw) = std::fs::read_to_string(&file) else {
                return Some(bad_req("Could not read DeepAI credentials file"));
            };
            let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
                return Some(bad_req("Invalid JSON in DeepAI credentials file"));
            };
            let api_key = doc
                .get("api_key")
                .or_else(|| doc.get("apiKey"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if api_key.is_empty() {
                return Some(bad_req("No DeepAI API key found in credentials file"));
            }
            let name = doc
                .get("username")
                .or_else(|| doc.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("DeepAI");
            let is_pro = doc
                .get("is_pro")
                .or_else(|| doc.get("isPro"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let mut acct = serde_json::Map::new();
            acct.insert(
                "id".into(),
                json!(uuid::Uuid::new_v4().simple().to_string()),
            );
            acct.insert("name".into(), json!(name));
            acct.insert("apiKey".into(), json!(api_key));
            acct.insert("isPro".into(), json!(is_pro));
            acct.insert("enabled".into(), json!(true));
            if let Err(e) = account_store::upsert_account(&mut settings, "deepai", &acct) {
                return Some(bad_req(e));
            }
            let snap = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
            Some(ok_json(json!({
                "ok": true,
                "imported": true,
                "path": file.to_string_lossy(),
            })))
        }
        (&Method::GET, "/admin/deepai/login/status") => {
            Some(ok_json(state.providers.deepai_login.status()))
        }
        (&Method::POST, "/admin/deepai/login/cancel") => {
            Some(ok_json(state.providers.deepai_login.cancel()))
        }
        (&Method::POST, "/admin/deepai/login/start") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let prov_route = settings
                .get("deepai")
                .and_then(|d| d.get("routeId"))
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
                        json!({ "id": "", "running": false, "status": "failed", "error": e }),
                    ));
                }
            };
            let origin = settings
                .get("deepai")
                .and_then(|d| d.get("origin"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(ok_json(
                state
                    .providers
                    .deepai_login
                    .start(
                        state.backend.client.clone(),
                        exit,
                        origin,
                        state.backend.state_dir.clone(),
                        state.providers.deepai.pool.clone(),
                    )
                    .await,
            ))
        }
        (&Method::POST, "/admin/deepai/login/callback") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (mut code, mut cb_state) = (
                val.get("code").and_then(Value::as_str).unwrap_or("").to_owned(),
                val.get("state").and_then(Value::as_str).unwrap_or("").to_owned(),
            );
            if (code.is_empty() || cb_state.is_empty())
                && let Some(raw_url) = val.get("url").and_then(Value::as_str)
                && let Ok(parsed) = url::Url::parse(raw_url.trim())
            {
                for (k, v) in parsed.query_pairs() {
                    if k == "code" && code.is_empty() {
                        code = v.into_owned();
                    } else if k == "state" && cb_state.is_empty() {
                        cb_state = v.into_owned();
                    }
                }
            }
            let code = code.as_str();
            let cb_state = cb_state.as_str();
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let prov_route = settings
                .get("deepai")
                .and_then(|d| d.get("routeId"))
                .and_then(Value::as_str);
            let exit = match super::native_exit_resolver::resolve_exit(
                &settings,
                prov_route,
                &state.proxies,
                now,
            ) {
                Ok((_, e)) => e,
                Err(e) => {
                    return Some(super::direct::json_response(
                        StatusCode::BAD_GATEWAY,
                        json!({ "error": e }),
                    ));
                }
            };
            let origin = settings
                .get("deepai")
                .and_then(|d| d.get("origin"))
                .and_then(Value::as_str);
            match state
                .providers
                .deepai_login
                .redeem_manual(
                    code,
                    cb_state,
                    &state.backend.client,
                    &exit,
                    origin,
                    &state.backend.state_dir,
                    &state.providers.deepai.pool,
                )
                .await
            {
                Ok(st) => Some(ok_json(st)),
                Err((status, msg)) => Some(super::direct::json_response(
                    StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
                    json!({ "error": msg }),
                )),
            }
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
            let Some(root) = settings.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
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
        (&Method::POST, "/admin/deepai/routing/test")
        | (&Method::POST, "/admin/deepai/routing/retest") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let raw_urls: Vec<String> = if let Some(u) = val.get("url").and_then(Value::as_str) {
                vec![u.to_owned()]
            } else {
                settings
                    .get("deepai")
                    .and_then(|d| d.get("routing"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.get("url")
                                    .and_then(Value::as_str)
                                    .or_else(|| item.as_str())
                                    .map(str::to_owned)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let target = val
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("https://api.deepai.org");
            let mut results = Vec::new();
            let mut clean = 0usize;
            for proxy_url in &raw_urls {
                let exit = super::compatible_exit::Exit::Proxy {
                    url: proxy_url.clone(),
                };
                let started = std::time::Instant::now();
                let res = match super::native_exit_resolver::reqwest_client_for_exit(
                    &state.backend.client,
                    &exit,
                ) {
                    Ok(c) => c
                        .head(target)
                        .timeout(std::time::Duration::from_secs(8))
                        .send()
                        .await
                        .map(|r| r.status().as_u16())
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(st) if st < 500 => {
                        clean += 1;
                        results.push(
                            json!({ "url": proxy_url, "ok": true, "status": st, "latencyMs": ms }),
                        );
                    }
                    Ok(st) => {
                        results.push(
                            json!({ "url": proxy_url, "ok": false, "status": st, "latencyMs": ms }),
                        );
                    }
                    Err(e) => {
                        results.push(
                            json!({ "url": proxy_url, "ok": false, "error": e, "latencyMs": ms }),
                        );
                    }
                }
            }
            Some(ok_json(json!({
                "ok": true,
                "tested": raw_urls.len(),
                "clean": clean,
                "results": results,
            })))
        }
        (&Method::POST, "/admin/deepai/routing/fix") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let mut kept = 0usize;
            if let Some(arr) = settings
                .get_mut("deepai")
                .and_then(|d| d.get_mut("routing"))
                .and_then(Value::as_array_mut)
            {
                arr.retain(|item| {
                    let u = item
                        .get("url")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        .unwrap_or("");
                    super::proxy_pool::validate_proxy_url(u).is_ok()
                });
                kept = arr.len();
            }
            let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
            Some(ok_json(json!({ "ok": true, "kept": kept })))
        }
        (&Method::POST, "/admin/qwenwork/mail/blocked/clear") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(obj) = settings
                .as_object_mut()
                .and_then(|r| r.entry("qwenwork").or_insert_with(|| json!({})).as_object_mut())
            {
                obj.insert("blockedDomains".into(), json!([]));
                let mail = obj.entry("mail").or_insert_with(|| json!({}));
                if let Some(m) = mail.as_object_mut() {
                    m.insert("blockedDomains".into(), json!([]));
                }
            }
            let snap = super::native_provider_ui_routes::public_mail_snapshot("qwenwork", &settings);
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(snap))
        }
        (&Method::POST, "/admin/qwenwork/mail/block") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let domain = val
                .get("domain")
                .and_then(Value::as_str)
                .map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase())
                .unwrap_or_default();
            if domain.is_empty() {
                return Some(bad_req("domain is required"));
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(root) = settings.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let qw = root.entry("qwenwork").or_insert_with(|| json!({}));
            if !qw.is_object() {
                *qw = json!({});
            }
            let Some(qw_obj) = qw.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let mail = qw_obj.entry("mail").or_insert_with(|| json!({}));
            if !mail.is_object() {
                *mail = json!({});
            }
            let Some(mail_obj) = mail.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let entry = mail_obj.entry("blockedDomains").or_insert_with(|| json!([]));
            if !entry.is_array() {
                *entry = json!([]);
            }
            if let Some(arr) = entry.as_array_mut()
                && !arr.iter().any(|x| x.as_str() == Some(domain.as_str()))
            {
                arr.push(json!(domain));
            }
            let out = super::native_provider_ui_routes::public_mail_snapshot("qwenwork", &settings);
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(out))
        }
        (&Method::POST, "/admin/qwenwork/mail/temptf/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let cfg = val
                .get("temptf")
                .or_else(|| {
                    settings
                        .get("qwenwork")
                        .and_then(|q| q.get("mail"))
                        .and_then(|m| m.get("temptf"))
                })
                .cloned()
                .unwrap_or_else(|| json!({}));
            let preview = val
                .get("previewEmail")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let route_id = settings
                .get("qwenwork")
                .and_then(|q| q.get("mailRouteId"))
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
            Some(
                match super::native_temp_mail::temptf_test(
                    &state.backend.client,
                    &exit,
                    None,
                    &cfg,
                    preview,
                )
                .await
                {
                    Ok(doc) => ok_json(doc),
                    Err(e) => super::direct::json_response(
                        StatusCode::BAD_GATEWAY,
                        json!({ "ok": false, "error": e }),
                    ),
                },
            )
        }
        (&Method::POST, "/admin/qwenwork/mail/tempmail-lol/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mut cfg = settings
                .get("qwenwork")
                .and_then(|q| q.get("mail"))
                .and_then(|m| m.get("tempmailLol"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            if let Some(incoming) = val.get("tempmailLol").and_then(Value::as_object)
                && let Some(target) = cfg.as_object_mut()
            {
                for (k, v) in incoming {
                    if k == "apiKey"
                        && v.as_str()
                            .is_some_and(|s| s.trim().is_empty() || s == "••••••••")
                    {
                        continue;
                    }
                    target.insert(k.clone(), v.clone());
                }
            }
            let preview = val
                .get("previewEmail")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let route_id = settings
                .get("qwenwork")
                .and_then(|q| q.get("mailRouteId"))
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
            Some(
                match super::native_temp_mail::tempmail_lol_test(
                    &state.backend.client,
                    &exit,
                    None,
                    &cfg,
                    preview,
                )
                .await
                {
                    Ok(doc) => ok_json(doc),
                    Err(e) => super::direct::json_response(
                        StatusCode::BAD_GATEWAY,
                        json!({ "ok": false, "error": e }),
                    ),
                },
            )
        }
        (&Method::POST, "/admin/qwenwork/mail/provider") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(root) = settings.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let qw = root.entry("qwenwork").or_insert_with(|| json!({}));
            if !qw.is_object() {
                *qw = json!({});
            }
            let Some(qw_obj) = qw.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let entry = qw_obj.entry("mail").or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            let Some(mail) = entry.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            for key in ["mailProvider", "temptf", "tempmailLol"] {
                if let Some(v) = val.get(key) {
                    if key == "tempmailLol"
                        && let Some(src) = v.as_object()
                    {
                        let slot = mail.entry("tempmailLol").or_insert_with(|| json!({}));
                        if !slot.is_object() {
                            *slot = json!({});
                        }
                        if let Some(dst) = slot.as_object_mut() {
                            for (lk, lv) in src {
                                if lk == "apiKey" && lv.as_str() == Some("••••••••") {
                                    continue;
                                }
                                if lk == "clearApiKey" && lv.as_bool() == Some(true) {
                                    dst.insert("apiKey".into(), json!(""));
                                    continue;
                                }
                                dst.insert(lk.clone(), lv.clone());
                            }
                        }
                    } else {
                        mail.insert(key.to_owned(), v.clone());
                    }
                }
            }
            let safe = super::native_provider_ui_routes::public_mail_snapshot("qwenwork", &settings);
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(json!({ "ok": true, "mail": safe })))
        }
        (&Method::POST, "/admin/qwenwork/inspect")
        | (&Method::POST, "/admin/workbuddy/inspect") => {
            let provider = if path.contains("workbuddy") {
                "workbuddy"
            } else {
                "qwenwork"
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let accounts = account_store::list_public(&settings, provider).unwrap_or_default();
            let pool = if provider == "workbuddy" {
                &state.providers.workbuddy.pool
            } else {
                &state.providers.qwenwork.pool
            };
            Some(ok_json(json!({
                "ok": true,
                "provider": provider,
                "ready": pool.ready_count(now),
                "total": pool.total_count(),
                "accounts": accounts,
            })))
        }
        (&Method::POST, "/admin/qwenwork/capacity")
        | (&Method::POST, "/admin/workbuddy/capacity") => {
            let provider = if path.contains("workbuddy") {
                "workbuddy"
            } else {
                "qwenwork"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let acct = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
                });
            let Some(acct) = acct else {
                return Some(super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "Account not found" }),
                ));
            };
            let token = acct
                .get("accessToken")
                .or_else(|| acct.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if token.is_empty() {
                return Some(bad_req("Account has no access token"));
            }
            let route_id = settings
                .get(provider)
                .and_then(|p| p.get("routeId"))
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
            let res = if provider == "workbuddy" {
                state
                    .providers
                    .workbuddy
                    .fetch_resource_summary_via_exit(&exit, id, token)
                    .await
            } else {
                state
                    .providers
                    .qwenwork
                    .fetch_balance_via_exit(&exit, id, token)
                    .await
            };
            Some(match res {
                Ok(data) => ok_json(json!({ "ok": true, "id": id, "capacity": data })),
                Err(e) => {
                    super::direct::json_response(StatusCode::BAD_GATEWAY, json!({ "error": e }))
                }
            })
        }
        (&Method::POST, "/admin/qwenwork/mail/delivery") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) =
                super::native_zai_batch::check_mail_delivery(state, "qwenwork", &val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::GET, "/admin/qwenwork/mail/delivery") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mail = s.get("qwenwork").and_then(|q| q.get("mail"));
            let domains = mail
                .and_then(|m| m.get("domains"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let configured = mail
                .and_then(|m| m.get("workerUrl").or_else(|| m.get("url")))
                .and_then(Value::as_str)
                .is_some_and(|u| !u.trim().is_empty())
                || domains.as_array().is_some_and(|a| !a.is_empty());
            Some(ok_json(json!({
                "ok": true,
                "configured": configured,
                "domains": domains,
            })))
        }
        (&Method::GET, "/admin/qwenwork/signup") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(
                super::native_qw_wb_accounts::public_qwen_signup_snapshot(&s),
            ))
        }
        (&Method::POST, "/admin/qwenwork/signup") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(super::native_qw_wb_accounts::handle_qwen_signup_post(
                state, &val,
            ))
        }
        (&Method::POST, "/admin/qwenwork/mail/route") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) =
                super::native_mail_worker::handle_route(state, "qwenwork", "route", val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::POST, "/admin/qwenwork/mail/preflight")
        | (&Method::POST, "/admin/qwenwork/mail/deploy")
        | (&Method::POST, "/admin/qwenwork/mail/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let action = path.rsplit('/').next().unwrap_or("test");
            let (st, doc) =
                super::native_mail_worker::handle_route(state, "qwenwork", action, val).await;
            Some(super::direct::json_response(st, doc))
        }
        _ => None,
    }
}
