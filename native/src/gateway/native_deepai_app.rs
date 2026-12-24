//! Shared DeepAI desktop credential discovery (`app-status` and `import-app`).
//! Matches `backend/providers/deepai/auth.ts` (`$T3CODE_HOME`, `$DEEPAI_CODE_HOME`, `~/.deepai-code`).
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn find_deepai_credentials(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p);
    } else {
        for var in ["T3CODE_HOME", "DEEPAI_CODE_HOME"] {
            if let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                let b = PathBuf::from(base);
                for sub in [".", "userdata/secrets", "secrets", "dev"] {
                    candidates.push(b.join(sub).join("deepai-account.bin"));
                }
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let b = PathBuf::from(home).join(".deepai-code");
            for sub in [".", "userdata/secrets", "secrets", "dev"] {
                candidates.push(b.join(sub).join("deepai-account.bin"));
            }
        }
        if let Some(app) = std::env::var_os("APPDATA") {
            candidates.push(
                PathBuf::from(app)
                    .join("DeepAI Code")
                    .join("deepai-account.bin"),
            );
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn app_status(state: &StandaloneState) -> Response {
    let hit = find_deepai_credentials(None);
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "found": hit.is_some(),
            "path": hit.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "accounts": state.providers.deepai.pool.total_count(),
        }),
    )
}

pub fn import_app(state: &StandaloneState, val: &Value) -> Response {
    let explicit = val
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let Some(file) = find_deepai_credentials(explicit) else {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "DeepAI desktop credentials were not found on this machine." }),
        );
    };
    let Ok(raw) = std::fs::read_to_string(&file) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Could not read DeepAI credentials file" }),
        );
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON in DeepAI credentials file" }),
        );
    };
    let api_key = doc
        .get("api_key")
        .or_else(|| doc.get("apiKey"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if api_key.is_empty() {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "No DeepAI API key found in credentials file" }),
        );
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
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "no_settings" }),
        );
    };
    let existing_id = settings
        .get("deepai")
        .and_then(|d| d.get("accounts"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|a| a.get("apiKey").and_then(Value::as_str) == Some(api_key))
                .and_then(|a| a.get("id").and_then(Value::as_str))
                .map(str::to_owned)
        });
    let mut acct = serde_json::Map::new();
    acct.insert(
        "id".into(),
        json!(existing_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())),
    );
    acct.insert("name".into(), json!(name));
    acct.insert("apiKey".into(), json!(api_key));
    acct.insert("isPro".into(), json!(is_pro));
    acct.insert("enabled".into(), json!(true));
    if let Err(e) = account_store::upsert_account(&mut settings, "deepai", &acct) {
        return super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
    }
    let snap = settings.clone();
    if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "imported": true,
            "path": file.to_string_lossy(),
        }),
    )
}

pub(super) fn deepai_routing_status(settings: &Value, phase: &str) -> Value {
    let raw = settings
        .pointer("/deepai/routing")
        .and_then(Value::as_array);
    let proxies: Vec<Value> = raw
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    if let Some(s) = item.as_str() {
                        let proto = s.split("://").next().unwrap_or("http").to_ascii_lowercase();
                        Some(json!({
                            "url": s,
                            "proto": proto,
                            "latencyMs": 0,
                            "checkedAt": 0,
                        }))
                    } else if item.is_object() {
                        let mut o = item.clone();
                        if let Some(map) = o.as_object_mut() {
                            let url = map
                                .get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            if !map.contains_key("proto") {
                                let proto = url
                                    .split("://")
                                    .next()
                                    .unwrap_or("http")
                                    .to_ascii_lowercase();
                                map.insert("proto".into(), json!(proto));
                            }
                            map.entry("latencyMs").or_insert(json!(0));
                            map.entry("checkedAt").or_insert(json!(0));
                        }
                        Some(o)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let count = proxies.len();
    let eff_phase = if phase.is_empty() {
        if count > 0 { "done" } else { "idle" }
    } else {
        phase
    };
    json!({
        "ok": true,
        "running": false,
        "phase": eff_phase,
        "sourcesTotal": 0,
        "sourcesDone": 0,
        "candidatesTotal": count,
        "tested": count,
        "clean": count,
        "chatVerified": 0,
        "nonProxyErrors": 0,
        "dirty": 0,
        "message": "",
        "startedAt": 0,
        "finishedAt": 0,
        "routeAttached": false,
        "cleanCount": count,
        "proxies": proxies,
        "routes": proxies,
    })
}

pub(super) async fn deepai_routing_test_or_retest(
    state: &StandaloneState,
    val: &Value,
    is_single_test: bool,
    now: u64,
) -> Value {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let raw_urls: Vec<String> = if let Some(u) = val.get("url").and_then(Value::as_str) {
        vec![u.to_owned()]
    } else {
        settings
            .pointer("/deepai/routing")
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
    let mut clean_entries = Vec::new();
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
        let proto = proxy_url
            .split("://")
            .next()
            .unwrap_or("http")
            .to_ascii_lowercase();
        match res {
            Ok(st) if st < 500 => {
                clean += 1;
                clean_entries.push(json!({
                    "url": proxy_url,
                    "proto": proto,
                    "latencyMs": ms,
                    "checkedAt": now,
                }));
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
    if is_single_test {
        let first = results.first().cloned().unwrap_or(json!({}));
        json!({
            "ok": first.get("ok").and_then(Value::as_bool).unwrap_or(false),
            "status": first.get("status").and_then(Value::as_u64).unwrap_or(0),
            "latencyMs": first.get("latencyMs").and_then(Value::as_u64).unwrap_or(0),
            "model": "",
            "proxy": first.get("url").and_then(Value::as_str).unwrap_or(""),
            "reply": "",
            "error": first.get("error").and_then(Value::as_str).unwrap_or(""),
            "tested": raw_urls.len(),
            "clean": clean,
            "results": results,
        })
    } else {
        if let Some(root) = settings.as_object_mut() {
            let d = root.entry("deepai").or_insert_with(|| json!({}));
            if let Some(obj) = d.as_object_mut() {
                obj.insert("routing".into(), json!(clean_entries));
            }
        }
        let snap = settings.clone();
        let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
        super::native_provider_snapshots::merge_snapshot(
            deepai_routing_status(&snap, "done"),
            json!({ "tested": raw_urls.len(), "clean": clean, "results": results }),
        )
    }
}

/// Probes one or all enabled DeepAI accounts against `GET /deepai_code/theos` through the configured exit.
pub async fn probe_accounts(
    state: &StandaloneState,
    target_id: Option<&str>,
    now: u64,
) -> Response {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base = settings
        .pointer("/deepai/origin")
        .or_else(|| settings.pointer("/deepai/baseUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://api.deepai.org")
        .trim()
        .trim_end_matches('/')
        .replace("https://api2.deepai.org", "https://api.deepai.org");
    let lane = settings
        .pointer("/deepai/lane")
        .or_else(|| settings.pointer("/deepai/settings/lane"))
        .or_else(|| settings.pointer("/deepai/detectedLane"))
        .and_then(Value::as_str)
        .unwrap_or("9")
        .to_owned();
    let route_id = settings
        .pointer("/deepai/routeId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let exit =
        super::native_exit_resolver::resolve_exit(&settings, route_id.as_deref(), &state.proxies, now)
            .map(|(_, e)| e)
            .unwrap_or(super::compatible_exit::Exit::Direct {});
    let theos_url = super::native_deepai_stream::deepai_model_url(&base, "/theos");
    let mut probed = 0usize;
    let mut ok_count = 0usize;
    let mut failed = 0usize;
    if let Some(arr) = settings
        .get_mut("deepai")
        .and_then(|d| d.get_mut("accounts"))
        .and_then(Value::as_array_mut)
    {
        for acct in arr.iter_mut() {
            let id = acct.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let enabled = acct.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled || target_id.is_some_and(|t| t != id) {
                continue;
            }
            let key = acct
                .get("apiKey")
                .or_else(|| acct.get("accessToken"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if key.is_empty() {
                continue;
            }
            let machine_id = acct
                .get("machineId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let check_in_nonce = acct
                .get("checkInNonce")
                .and_then(Value::as_str)
                .map(str::to_owned);
            probed += 1;
            let Ok(req) = super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &theos_url,
            ) else {
                failed += 1;
                continue;
            };
            let headers = super::native_deepai_stream::build_deepai_headers(
                &key,
                &lane,
                machine_id.as_deref(),
                None,
                None,
                check_in_nonce.as_deref(),
            );
            match req
                .headers(headers)
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    ok_count += 1;
                    let data: Value = resp.json().await.unwrap_or(json!({}));
                    if let Some(obj) = acct.as_object_mut() {
                        let remaining = data
                            .get("remaining")
                            .or_else(|| data.get("balance"))
                            .and_then(Value::as_f64);
                        let granted = data.get("granted").and_then(Value::as_f64);
                        let refresh_at = data
                            .get("refresh_at")
                            .or_else(|| data.get("refreshAt"))
                            .cloned()
                            .unwrap_or(json!(0));
                        if remaining.is_some() || granted.is_some() {
                            obj.insert(
                                "theos".into(),
                                json!({
                                    "remaining": remaining.unwrap_or(0.0),
                                    "granted": granted.unwrap_or(remaining.unwrap_or(0.0)),
                                    "refreshAt": refresh_at,
                                    "checkedAt": now,
                                }),
                            );
                        }
                        if let Some(pro) = data
                            .get("is_pro")
                            .or_else(|| data.get("isPro"))
                            .and_then(Value::as_bool)
                        {
                            obj.insert("isPro".into(), json!(pro));
                        }
                        if let Some(nonce) = data
                            .get("check_in")
                            .or_else(|| data.get("checkIn"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            obj.insert("checkInNonce".into(), json!(nonce));
                        }
                        obj.insert("ackedAt".into(), json!(now));
                        obj.insert("checkInAt".into(), json!(now));
                        obj.insert("status".into(), json!("ok"));
                        obj.remove("lastError");
                    }
                }
                Ok(resp) => {
                    failed += 1;
                    let st = resp.status().as_u16();
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkInAt".into(), json!(now));
                        obj.insert(
                            "status".into(),
                            json!(if st == 401 || st == 403 { "blocked" } else { "error" }),
                        );
                        obj.insert("lastError".into(), json!(format!("HTTP {st}")));
                    }
                }
                Err(e) => {
                    failed += 1;
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkInAt".into(), json!(now));
                        obj.insert("status".into(), json!("error"));
                        obj.insert("lastError".into(), json!(e.to_string()));
                    }
                }
            }
        }
    }
    let snap = settings.clone();
    if probed > 0 && crate::storage::save_settings(&state.backend.state_dir, settings).is_ok() {
        account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
    }
    super::direct::json_response(
        StatusCode::OK,
        super::native_provider_snapshots::merge_snapshot(
            super::native_provider_snapshots::deepai_snapshot(state, &snap),
            json!({
                "ok": failed == 0,
                "probed": probed,
                "succeeded": ok_count,
                "failed": failed,
            }),
        ),
    )
}
