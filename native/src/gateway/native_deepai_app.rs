//! Shared DeepAI desktop credential discovery (`app-status` and `import-app`).
//! Matches `backend/providers/deepai/auth.ts` (`$T3CODE_HOME`, `$DEEPAI_CODE_HOME`, `~/.deepai-code`).
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn effective_deepai_lane(settings: &Value) -> String {
    for ptr in ["/deepai/lane", "/deepai/settings/lane", "/deepai/detectedLane"] {
        if let Some(s) = settings
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return s.to_owned();
        }
    }
    "9".to_owned()
}

pub fn parse_json_f64(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    if let Some(n) = val.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        if !t.is_empty()
            && let Ok(n) = t.parse::<f64>()
            && n.is_finite()
        {
            return Some(n);
        }
    }
    None
}

pub fn parse_refresh_at_ms(v: Option<&Value>) -> u64 {
    let Some(val) = v else {
        return 0;
    };
    if let Some(n) = val.as_u64() {
        return if n > 0 && n < 1_000_000_000_000 {
            n.saturating_mul(1000)
        } else {
            n
        };
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return 0;
        }
        let has_tz = t.ends_with('Z')
            || t.ends_with('z')
            || (t.len() > 6
                && matches!(t.as_bytes()[t.len() - 6], b'+' | b'-')
                && t.as_bytes()[t.len() - 3] == b':');
        let normalized = if has_tz {
            t.to_owned()
        } else {
            format!("{t}Z")
        };
        if let Some(ms) = super::native_zai_client::parse_rfc3339_ms(&normalized) {
            return ms;
        }
    }
    0
}

pub fn find_deepai_credentials(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p);
    } else {
        for var in ["T3CODE_HOME", "DEEPAI_CODE_HOME"] {
            if let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                let b = PathBuf::from(base);
                for sub in [".", "userdata/secrets", "secrets", "dev", "dev/secrets"] {
                    candidates.push(b.join(sub).join("deepai-account.bin"));
                }
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let b = PathBuf::from(home).join(".deepai-code");
            for sub in [".", "userdata/secrets", "secrets", "dev", "dev/secrets"] {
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
    let mut username = String::new();
    let mut is_pro = false;
    if let Some(ref p) = hit
        && let Ok(raw) = std::fs::read_to_string(p)
        && let Ok(doc) = serde_json::from_str::<Value>(&raw)
    {
        username = doc
            .get("username")
            .or_else(|| doc.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        is_pro = doc
            .get("is_pro")
            .or_else(|| doc.get("isPro"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "found": hit.is_some(),
            "path": hit.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "username": username,
            "isPro": is_pro,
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
    let base = settings
        .pointer("/deepai/origin")
        .or_else(|| settings.pointer("/deepai/baseUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://api.deepai.org")
        .trim()
        .trim_end_matches('/')
        .replace("https://api2.deepai.org", "https://api.deepai.org");
    let lane = effective_deepai_lane(&settings);
    let auth_acct = first_enabled_deepai_account(&settings);
    let explicit_target = val.get("target").and_then(Value::as_str);
    let mut results = Vec::new();
    let mut clean_entries = Vec::new();
    let mut clean = 0usize;
    let mut chat_verified = 0usize;
    for proxy_url in &raw_urls {
        let (ok, st, ms, err, verified) = probe_deepai_proxy(
            &state.backend.client,
            proxy_url,
            &base,
            &lane,
            auth_acct.as_ref().map(|(k, m)| (k.as_str(), m.as_deref())),
            explicit_target,
        )
        .await;
        let proto = proxy_url
            .split("://")
            .next()
            .unwrap_or("http")
            .to_ascii_lowercase();
        if ok {
            clean += 1;
            if verified {
                chat_verified += 1;
            }
            clean_entries.push(json!({
                "url": proxy_url,
                "proto": proto,
                "latencyMs": ms,
                "checkedAt": now,
                "chatVerified": verified,
                "status": st,
            }));
            results.push(json!({
                "url": proxy_url,
                "ok": true,
                "status": st,
                "latencyMs": ms,
                "chatVerified": verified,
            }));
        } else if !err.is_empty() {
            results.push(
                json!({ "url": proxy_url, "ok": false, "error": err, "latencyMs": ms }),
            );
        } else {
            results.push(
                json!({ "url": proxy_url, "ok": false, "status": st, "latencyMs": ms }),
            );
        }
    }
    if is_single_test {
        let first = results.first().cloned().unwrap_or(json!({}));
        json!({
            "ok": first.get("ok").and_then(Value::as_bool).unwrap_or(false),
            "status": first.get("status").and_then(Value::as_u64).unwrap_or(0),
            "latencyMs": first.get("latencyMs").and_then(Value::as_u64).unwrap_or(0),
            "chatVerified": first.get("chatVerified").and_then(Value::as_bool).unwrap_or(false),
            "model": "",
            "proxy": first.get("url").and_then(Value::as_str).unwrap_or(""),
            "reply": "",
            "error": first.get("error").and_then(Value::as_str).unwrap_or(""),
            "tested": raw_urls.len(),
            "clean": clean,
            "chatVerifiedCount": chat_verified,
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
            json!({
                "tested": raw_urls.len(),
                "clean": clean,
                "chatVerified": chat_verified,
                "results": results,
            }),
        )
    }
}

fn first_enabled_deepai_account(settings: &Value) -> Option<(String, Option<String>)> {
    settings
        .pointer("/deepai/accounts")
        .and_then(Value::as_array)?
        .iter()
        .find(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .and_then(|a| {
            let key = a
                .get("apiKey")
                .or_else(|| a.get("accessToken"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_owned();
            let mid = a
                .get("machineId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some((key, mid))
        })
}

async fn probe_deepai_proxy(
    client: &reqwest::Client,
    proxy_url: &str,
    base: &str,
    lane: &str,
    auth: Option<(&str, Option<&str>)>,
    explicit_target: Option<&str>,
) -> (bool, u16, u64, String, bool) {
    let exit = super::compatible_exit::Exit::Proxy {
        url: proxy_url.to_owned(),
    };
    let started = std::time::Instant::now();
    let res = match super::native_exit_resolver::reqwest_client_for_exit(client, &exit) {
        Ok(c) => {
            if let Some((api_key, machine_id)) = auth
                && explicit_target.is_none()
            {
                let url = super::native_deepai_stream::deepai_model_url(base, "/models");
                let headers = super::native_deepai_stream::build_deepai_headers(
                    api_key, lane, machine_id, None, None, None, false,
                );
                c.get(&url)
                    .headers(headers)
                    .timeout(std::time::Duration::from_secs(8))
                    .send()
                    .await
                    .map(|r| (r.status().as_u16(), true))
                    .map_err(|e| e.to_string())
            } else {
                let target = explicit_target.unwrap_or(base);
                c.head(target)
                    .timeout(std::time::Duration::from_secs(8))
                    .send()
                    .await
                    .map(|r| (r.status().as_u16(), false))
                    .map_err(|e| e.to_string())
            }
        }
        Err(e) => Err(e),
    };
    let ms = started.elapsed().as_millis() as u64;
    match res {
        Ok((st, authed)) if authed => (st < 400 && st != 403, st, ms, String::new(), st < 400),
        Ok((st, _)) => (st < 500 && st != 403, st, ms, String::new(), false),
        Err(e) => (false, 0, ms, e, false),
    }
}

/// Harvests proxies from settings, proxy pool, and existing `deepai.routing`, probes them
/// against DeepAI, and attaches `"deepai-proxy-pool"` when clean proxies are found.
pub(super) async fn deepai_routing_fix(state: &StandaloneState, now: u64) -> Value {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut seen = std::collections::HashSet::<String>::new();
    let mut candidates = Vec::<String>::new();
    let mut push_url = |raw: &str| {
        let u = raw.trim();
        if (u.starts_with("http://")
            || u.starts_with("https://")
            || u.starts_with("socks5://")
            || u.starts_with("socks5h://")
            || u.starts_with("socks4://"))
            && seen.insert(u.to_owned())
        {
            candidates.push(u.to_owned());
        }
    };
    if let Some(arr) = settings.get("proxies").and_then(Value::as_array) {
        for p in arr {
            if let Some(u) = p.get("url").and_then(Value::as_str).or_else(|| p.as_str()) {
                push_url(u);
            }
        }
    }
    if let Some(arr) = settings.pointer("/deepai/routing").and_then(Value::as_array) {
        for p in arr {
            if let Some(u) = p.get("url").and_then(Value::as_str).or_else(|| p.as_str()) {
                push_url(u);
            }
        }
    }
    for p in state.proxies.list() {
        push_url(&p.url);
    }

    let base = settings
        .pointer("/deepai/origin")
        .or_else(|| settings.pointer("/deepai/baseUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://api.deepai.org")
        .trim()
        .trim_end_matches('/')
        .replace("https://api2.deepai.org", "https://api.deepai.org");
    let lane = effective_deepai_lane(&settings);
    let auth_acct = first_enabled_deepai_account(&settings);
    let mut clean_entries = Vec::new();
    let mut pool_urls = Vec::new();
    let mut dirty = 0usize;
    let mut chat_verified = 0usize;
    for proxy_url in candidates.iter().take(24) {
        let (ok, st, ms, _err, verified) = probe_deepai_proxy(
            &state.backend.client,
            proxy_url,
            &base,
            &lane,
            auth_acct.as_ref().map(|(k, m)| (k.as_str(), m.as_deref())),
            None,
        )
        .await;
        if ok {
            let proto = proxy_url
                .split("://")
                .next()
                .unwrap_or("http")
                .to_ascii_lowercase();
            if verified {
                chat_verified += 1;
            }
            pool_urls.push(proxy_url.clone());
            clean_entries.push(json!({
                "url": proxy_url,
                "proto": proto,
                "latencyMs": ms,
                "checkedAt": now,
                "chatVerified": verified,
                "status": st,
            }));
        } else {
            dirty += 1;
        }
    }
    let route_attached = !pool_urls.is_empty();
    if let Some(root) = settings.as_object_mut() {
        if route_attached {
            let routes = root
                .entry("routes")
                .or_insert_with(|| json!([]))
                .as_array_mut();
            if let Some(routes) = routes {
                let first_url = pool_urls[0].clone();
                let route_obj = json!({
                    "id": "deepai-proxy-pool",
                    "name": "DeepAI Proxy Pool",
                    "kind": "proxy",
                    "url": first_url,
                    "poolUrls": pool_urls,
                    "enabled": true,
                    "updatedAt": now,
                });
                if let Some(existing) = routes
                    .iter_mut()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some("deepai-proxy-pool"))
                {
                    *existing = route_obj;
                } else {
                    routes.push(route_obj);
                }
            }
        }
        let d = root.entry("deepai").or_insert_with(|| json!({}));
        if let Some(obj) = d.as_object_mut() {
            obj.insert("routing".into(), json!(clean_entries));
            if route_attached {
                obj.insert("routeId".into(), json!("deepai-proxy-pool"));
            }
        }
    }
    let snap = settings.clone();
    let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
    let clean_count = clean_entries.len();
    super::native_provider_snapshots::merge_snapshot(
        deepai_routing_status(&snap, "done"),
        json!({
            "candidatesTotal": candidates.len(),
            "tested": candidates.len().min(24),
            "clean": clean_count,
            "cleanCount": clean_count,
            "chatVerified": chat_verified,
            "dirty": dirty,
            "routeAttached": route_attached,
            "finishedAt": now,
            "message": if route_attached {
                format!("Attached deepai-proxy-pool with {clean_count} clean proxy(ies).")
            } else {
                "No clean DeepAI proxies found.".to_owned()
            },
        }),
    )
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
    let mut lane = effective_deepai_lane(&settings);
    let mut detected_lane_update: Option<String> = None;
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
            let mut retried_lane = false;
            loop {
                let Ok(req) = super::native_exit_resolver::request_for_exit(
                    &state.backend.client,
                    &exit,
                    reqwest::Method::GET,
                    &theos_url,
                ) else {
                    failed += 1;
                    break;
                };
                let headers = super::native_deepai_stream::build_deepai_headers(
                    &key,
                    &lane,
                    machine_id.as_deref(),
                    None,
                    None,
                    check_in_nonce.as_deref(),
                    true,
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
                        if let Some(lv) = data
                            .get("lane_version")
                            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        {
                            let cur_n = lane.parse::<u64>().unwrap_or(0);
                            if lv > cur_n {
                                lane = lv.to_string();
                                detected_lane_update = Some(lane.clone());
                            }
                        }
                        if let Some(obj) = acct.as_object_mut() {
                            let balance = parse_json_f64(data.get("balance"))
                                .or_else(|| parse_json_f64(data.get("remaining")));
                            let granted = parse_json_f64(data.get("granted"));
                            let raw_refresh = data
                                .get("refresh_at")
                                .or_else(|| data.get("refreshAt"));
                            let refresh_ms = parse_refresh_at_ms(raw_refresh);
                            let refresh_iso = raw_refresh
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_default();
                            if balance.is_some() || granted.is_some() || refresh_ms > 0 {
                                let rem = balance.unwrap_or(0.0);
                                obj.insert(
                                    "theos".into(),
                                    json!({
                                        "balance": rem,
                                        "remaining": rem,
                                        "granted": granted.unwrap_or(rem),
                                        "refreshAt": if !refresh_iso.is_empty() { json!(refresh_iso) } else { json!(refresh_ms) },
                                        "refreshAtMs": refresh_ms,
                                        "checkedAt": now,
                                    }),
                                );
                            }
                            if let Some(lv) = data.get("lane_version") {
                                obj.insert("laneVersion".into(), lv.clone());
                            }
                            if let Some(pro) = data
                                .get("is_pro")
                                .or_else(|| data.get("isPro"))
                                .and_then(Value::as_bool)
                            {
                                obj.insert("isPro".into(), json!(pro));
                            }
                            let ci_val = data.get("check_in").or_else(|| data.get("checkIn"));
                            if let Some(ci_obj) = ci_val.and_then(Value::as_object) {
                                if let Some(nonce) = ci_obj
                                    .get("nonce")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    obj.insert("checkInNonce".into(), json!(nonce));
                                }
                                if let Some(secs) = ci_obj.get("seconds").and_then(Value::as_u64) {
                                    obj.insert("checkInSeconds".into(), json!(secs));
                                }
                            } else if let Some(nonce) = ci_val
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                obj.insert("checkInNonce".into(), json!(nonce));
                            }
                            obj.insert("ackedAt".into(), json!(now));
                            obj.insert("checkInAt".into(), json!(now));
                            obj.insert("status".into(), json!("ok"));
                            obj.remove("lastError");
                            if balance.is_some_and(|b| b > 0.0) {
                                obj.insert("quotaUntil".into(), json!(0));
                            }
                        }
                        break;
                    }
                    Ok(resp) => {
                        let st = resp.status().as_u16();
                        let text = resp.text().await.unwrap_or_default();
                        let err_code = serde_json::from_str::<Value>(&text)
                            .ok()
                            .and_then(|v| {
                                v.pointer("/error/code")
                                    .or_else(|| v.get("code"))
                                    .and_then(Value::as_str)
                                    .map(|s| s.to_ascii_lowercase())
                            })
                            .unwrap_or_default();
                        if (st == 426 || err_code == "lane_version_unsupported") && !retried_lane {
                            retried_lane = true;
                            if let Ok(detected) = state
                                .providers
                                .deepai
                                .detect_lane_via_exit(&exit, &key, &lane, Some(&base))
                                .await
                                && detected != lane
                            {
                                lane = detected.clone();
                                detected_lane_update = Some(detected);
                                continue;
                            }
                        }
                        failed += 1;
                        if let Some(obj) = acct.as_object_mut() {
                            obj.insert("checkInAt".into(), json!(now));
                            if err_code == "social_login_required" {
                                obj.insert("status".into(), json!("blocked"));
                                obj.insert("lastError".into(), json!("social_login_required"));
                            } else if err_code == "check_in_refused" {
                                obj.insert("checkInLockedUntil".into(), json!(now + 6 * 3_600_000));
                                obj.insert("lastError".into(), json!("check_in_refused"));
                            } else {
                                obj.insert(
                                    "status".into(),
                                    json!(if st == 401 || st == 403 {
                                        "blocked"
                                    } else {
                                        "error"
                                    }),
                                );
                                obj.insert("lastError".into(), json!(format!("HTTP {st}")));
                            }
                        }
                        break;
                    }
                    Err(e) => {
                        failed += 1;
                        if let Some(obj) = acct.as_object_mut() {
                            obj.insert("checkInAt".into(), json!(now));
                            obj.insert("status".into(), json!("error"));
                            obj.insert("lastError".into(), json!(e.to_string()));
                        }
                        break;
                    }
                }
            }
        }
    }
    if let Some(dl) = detected_lane_update
        && let Some(obj) = settings
            .as_object_mut()
            .and_then(|r| r.entry("deepai").or_insert_with(|| json!({})).as_object_mut())
    {
        obj.insert("detectedLane".into(), json!(dl));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deepai_lane_string_numbers_refresh_iso_and_omits_chat_checkin_headers() {
        let s = json!({ "deepai": { "lane": "", "detectedLane": "12" } });
        assert_eq!(effective_deepai_lane(&s), "12");
        assert_eq!(parse_json_f64(Some(&json!("15.5"))), Some(15.5));
        assert_eq!(parse_json_f64(Some(&json!(""))), None);
        assert!(parse_refresh_at_ms(Some(&json!("2026-12-25T00:00:00"))) > 1_700_000_000_000);
        let valid_nonce = "0123456789abcdef0123456789abcdef";
        let chat_h = super::super::native_deepai_stream::build_deepai_headers(
            "k",
            "12",
            None,
            None,
            None,
            Some(valid_nonce),
            false,
        );
        assert!(chat_h.get("x-deepai-code-check-in").is_none());
        let probe_h = super::super::native_deepai_stream::build_deepai_headers(
            "k",
            "12",
            None,
            None,
            None,
            Some(valid_nonce),
            true,
        );
        assert_eq!(
            probe_h
                .get("x-deepai-code-check-in")
                .and_then(|v| v.to_str().ok()),
            Some(valid_nonce)
        );
    }
}
