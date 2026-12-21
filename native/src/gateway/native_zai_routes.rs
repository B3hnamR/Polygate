//! Isolated native Rust handlers for the Z.ai workspace (`/admin/zai/*`).
//! Strictly reads/writes `settings.zai` and `state.providers.zai`.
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

fn update_zai_section(state: &StandaloneState, key: &str, val: Value) -> Response {
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let Some(root) = settings.as_object_mut() else {
        return bad_req("corrupt_settings");
    };
    let zai = root.entry("zai").or_insert_with(|| json!({}));
    if let Some(obj) = zai.as_object_mut() {
        let slot = obj.entry(key).or_insert_with(|| json!({}));
        super::native_zai_batch::merge_json(slot, val);
    }
    save_settings(state, settings)
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    if !path.starts_with("/admin/zai/") {
        return None;
    }
    let now = now_ms();
    match (method, path) {
        (&Method::POST, "/admin/zai/account") | (&Method::POST, "/admin/zai/account/password") => {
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
            if let Err(e) = account_store::upsert_account(&mut settings, "zai", obj) {
                return Some(bad_req(e));
            }
            account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/zai/breaker/reset") => {
            state.providers.zai.reset_edge_breaker();
            Some(ok_json(json!({
                "ok": true,
                "open": state.providers.zai.edge_is_open(now),
            })))
        }
        (&Method::POST, "/admin/zai/refresh") | (&Method::POST, "/admin/zai/refresh-all") => {
            Some(ok_json(json!({
                "ok": true,
                "ready": state.providers.zai.pool.ready_count(now),
                "total": state.providers.zai.pool.total_count(),
            })))
        }
        (&Method::GET, "/admin/zai/claims/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let base = super::native_zai_import::public_claims_status(&s);
            Some(ok_json(super::native_zai_batch::claims_status_overlay(
                state, base,
            )))
        }
        (&Method::POST, "/admin/zai/claims/schedule") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "claimsSchedule", v))
        }
        (&Method::POST, "/admin/zai/claims/start") => {
            Some(super::native_zai_batch::handle_claims_action(state, "start").await)
        }
        (&Method::POST, "/admin/zai/claims/stop") => {
            Some(super::native_zai_batch::handle_claims_action(state, "stop").await)
        }
        (&Method::POST, "/admin/zai/captcha/config") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "captcha", v))
        }
        (&Method::POST, "/admin/zai/captcha/mint") => Some(super::direct::json_response(
            StatusCode::NOT_IMPLEMENTED,
            json!({
                "ok": false,
                "error": "Optional happy-dom captcha mint helper is not bundled in native mode; use manual, classic, AI, or in-app captcha cards."
            }),
        )),
        (&Method::GET, "/admin/zai/captcha/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mode = s
                .get("zai")
                .and_then(|z| z.get("captcha"))
                .and_then(|c| c.get("mode"))
                .and_then(Value::as_str)
                .unwrap_or("manual");
            Some(ok_json(json!({
                "ready": 0,
                "pending": 0,
                "minting": false,
                "mode": mode,
            })))
        }
        (&Method::GET, "/admin/zai/autogen") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(json!({
                "status": super::native_zai_import::public_autogen_snapshot(&s),
                "savedConfig": super::native_zai_import::public_autogen_config(&s),
            })))
        }
        (&Method::POST, "/admin/zai/autogen/config") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let res = update_zai_section(state, "autogen", v);
            if res.status() != StatusCode::OK {
                return Some(res);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(json!({
                "ok": true,
                "savedConfig": super::native_zai_import::public_autogen_config(&s),
                "status": super::native_zai_import::public_autogen_snapshot(&s),
            })))
        }
        (&Method::POST, "/admin/zai/autogen/pause")
        | (&Method::POST, "/admin/zai/autogen/reset")
        | (&Method::POST, "/admin/zai/autogen/resume")
        | (&Method::POST, "/admin/zai/autogen/start")
        | (&Method::POST, "/admin/zai/autogen/stop") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let action = path.rsplit('/').next().unwrap_or("stop");
            Some(super::native_zai_batch::handle_autogen_action(
                state, action, &s,
            ))
        }
        (&Method::GET, "/admin/zai/generator") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(
                super::native_zai_import::public_generator_snapshot(state, &s),
            ))
        }
        (&Method::POST, "/admin/zai/generator/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let res = update_zai_section(state, "generator", v);
            if res.status() != StatusCode::OK {
                return Some(res);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(json!({
                "ok": true,
                "settings": super::native_zai_import::public_generator_settings(&s),
            })))
        }
        (&Method::POST, "/admin/zai/generator/stop") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let id = val.get("id").and_then(Value::as_str);
            let mut out = state.zai_generator.stop(id);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("workers".into(), json!(state.zai_generator.list_workers()));
            }
            Some(ok_json(out))
        }
        (&Method::POST, "/admin/zai/generator/workers/clear") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let kind = val
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| matches!(*k, "manual" | "autogen"));
            let mut out = state.zai_generator.clear_finished(kind);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("workers".into(), json!(state.zai_generator.list_workers()));
            }
            super::native_zai_batch::clear_workers_in_settings(state, kind);
            Some(ok_json(out))
        }
        (&Method::POST, "/admin/zai/generator/workers/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let mut out = state.zai_generator.remove(id);
            if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
                if let Some(arr) = settings
                    .get_mut("zai")
                    .and_then(|z| z.get_mut("workers"))
                    .and_then(Value::as_array_mut)
                {
                    arr.retain(|w| w.get("id").and_then(Value::as_str) != Some(id));
                }
                let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
            }
            if let Some(obj) = out.as_object_mut() {
                obj.insert("workers".into(), json!(state.zai_generator.list_workers()));
            }
            Some(ok_json(out))
        }
        (&Method::POST, "/admin/zai/generator/start") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let hub_url = if state.backend.url.is_empty() {
                format!("http://{}", state.backend.address)
            } else {
                state.backend.url.clone()
            };
            match state.zai_generator.start_manual(
                &state.backend.state_dir,
                &settings,
                &val,
                &hub_url,
                &state.backend.admin_token,
            ) {
                Ok(started) => Some(ok_json(json!({
                    "ok": true,
                    "started": started,
                    "workers": state.zai_generator.list_workers(),
                }))),
                Err(e) => Some(super::direct::json_response(
                    StatusCode::BAD_REQUEST,
                    json!({
                        "ok": false,
                        "error": e,
                        "workers": state.zai_generator.list_workers(),
                    }),
                )),
            }
        }
        (&Method::POST, "/admin/zai/generator/import-results") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let gen_dir = state.backend.state_dir.join("zai").join("generator");
            let mut imported = 0usize;
            let mut emails = Vec::new();
            for base in [gen_dir.join("results"), gen_dir] {
                let Ok(entries) = std::fs::read_dir(&base) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let ok_name = name.ends_with(".txt")
                        && (name.starts_with("startplan")
                            || name.starts_with("starter")
                            || name.starts_with("accounts500m"));
                    if !ok_name || !path.is_file() {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    for line in text.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() || trimmed.starts_with('#') {
                            continue;
                        }
                        let mut parts = trimmed.splitn(3, [':', '|', '\t']);
                        let email = parts.next().unwrap_or("").trim();
                        let password = parts.next().unwrap_or("").trim();
                        let token = parts.next().unwrap_or("").trim();
                        if !email.contains('@') {
                            continue;
                        }
                        let mut obj = serde_json::Map::new();
                        obj.insert("email".into(), json!(email));
                        if !password.is_empty() {
                            obj.insert("password".into(), json!(password));
                        }
                        if !token.is_empty() {
                            obj.insert("token".into(), json!(token));
                        }
                        if account_store::upsert_account(&mut settings, "zai", &obj).is_ok() {
                            imported += 1;
                            emails.push(email.to_owned());
                        }
                    }
                }
            }
            if imported > 0 {
                account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
                let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
            }
            Some(ok_json(json!({
                "ok": true,
                "imported": imported,
                "updated": 0,
                "emails": emails,
                "ready": state.providers.zai.pool.ready_count(now),
                "total": state.providers.zai.pool.total_count(),
            })))
        }
        (&Method::POST, "/admin/zai/mail/blocked/clear") => {
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(z) = settings
                .as_object_mut()
                .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            {
                z.insert("blockedDomains".into(), json!([]));
                if let Some(m) = z.entry("mail").or_insert_with(|| json!({})).as_object_mut() {
                    m.insert("blockedDomains".into(), json!([]));
                }
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/zai/mail/block") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let domain = val
                .get("domain")
                .and_then(Value::as_str)
                .map(|d| d.trim().to_ascii_lowercase())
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
            let zai = root.entry("zai").or_insert_with(|| json!({}));
            if !zai.is_object() {
                *zai = json!({});
            }
            let Some(zai_obj) = zai.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let mail = zai_obj.entry("mail").or_insert_with(|| json!({}));
            if !mail.is_object() {
                *mail = json!({});
            }
            let Some(mail_obj) = mail.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let entry = mail_obj
                .entry("blockedDomains")
                .or_insert_with(|| json!([]));
            if !entry.is_array() {
                *entry = json!([]);
            }
            let Some(arr) = entry.as_array_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            if !arr.iter().any(|x| x.as_str() == Some(domain.as_str())) {
                arr.push(json!(domain));
            }
            let out = arr.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(json!({ "ok": true, "blockedDomains": out })))
        }
        (&Method::GET, "/admin/zai/mail/delivery")
        | (&Method::POST, "/admin/zai/mail/delivery") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mail = s.get("zai").and_then(|z| z.get("mail"));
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
        (&Method::POST, "/admin/zai/mail/route") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) =
                super::native_mail_worker::handle_route(state, "zai", "route", val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::POST, "/admin/zai/mail/preflight")
        | (&Method::POST, "/admin/zai/mail/deploy")
        | (&Method::POST, "/admin/zai/mail/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let action = path.rsplit('/').next().unwrap_or("test");
            let (st, doc) =
                super::native_mail_worker::handle_route(state, "zai", action, val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::GET, "/admin/zai/proxies") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let list = s
                .get("zai")
                .and_then(|z| z.get("proxies"))
                .cloned()
                .unwrap_or(json!([]));
            let outcomes = s
                .get("zai")
                .and_then(|z| z.get("proxyOutcomes"))
                .and_then(Value::as_object);
            let mut used = 0usize;
            let mut bad = 0usize;
            let mut dead = 0usize;
            if let Some(map) = outcomes {
                for v in map.values() {
                    match v.as_str() {
                        Some("used") => used += 1,
                        Some("bad") => bad += 1,
                        Some("dead") => dead += 1,
                        _ => {}
                    }
                }
            }
            let count = list.as_array().map_or(0, Vec::len);
            let preset = s
                .get("zai")
                .and_then(|z| z.get("proxyPreset"))
                .and_then(Value::as_str)
                .unwrap_or("balanced");
            Some(ok_json(json!({
                "proxies": list,
                "verifiedCount": count,
                "usedCount": used,
                "badCount": bad,
                "deadCount": dead,
                "countryCount": 0,
                "verifyJob": { "running": false, "done": 0, "total": 0 },
                "config": { "preset": preset },
            })))
        }
        (&Method::POST, "/admin/zai/proxies/clear") => {
            Some(update_zai_section(state, "proxies", json!([])))
        }
        (&Method::POST, "/admin/zai/proxies/mark") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let url = val
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let outcome = val.get("outcome").and_then(Value::as_str).unwrap_or("");
            if url.is_empty() || !matches!(outcome, "used" | "bad" | "dead") {
                return Some(bad_req("url and valid outcome (used|bad|dead) required"));
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(root) = settings.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let zai = root.entry("zai").or_insert_with(|| json!({}));
            if !zai.is_object() {
                *zai = json!({});
            }
            let Some(zai_obj) = zai.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            let entry = zai_obj.entry("proxyOutcomes").or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            let Some(map) = entry.as_object_mut() else {
                return Some(bad_req("corrupt_settings"));
            };
            map.insert(url.to_owned(), json!(outcome));
            let count = map.len();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(bad_req("save_failed"));
            }
            Some(ok_json(
                json!({ "ok": true, "url": url, "outcome": outcome, "count": count }),
            ))
        }
        (&Method::POST, "/admin/zai/proxies/stop") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::POST, "/admin/zai/proxies/verify") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(preset) = val
                .get("preset")
                .and_then(Value::as_str)
                .filter(|p| matches!(*p, "balanced" | "thorough" | "fast"))
                && let Some(obj) = settings
                    .as_object_mut()
                    .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            {
                obj.insert("proxyPreset".into(), json!(preset));
            }
            let target = val
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("https://cloudflare.com/cdn-cgi/trace");
            let urls: Vec<String> = if let Some(arr) = val.get("urls").and_then(Value::as_array) {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .take(200)
                    .collect()
            } else {
                settings
                    .get("zai")
                    .and_then(|z| z.get("proxies"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.get("url")
                                    .and_then(Value::as_str)
                                    .or_else(|| item.as_str())
                                    .map(str::to_owned)
                            })
                            .take(200)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let timeout_ms = val
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .unwrap_or(6_000)
                .clamp(1_000, 30_000);
            let mut verified = 0usize;
            let mut bad = 0usize;
            let mut dead = 0usize;
            let mut results = Vec::new();
            let mut outcomes = serde_json::Map::new();
            for proxy_url in &urls {
                if super::proxy_pool::validate_proxy_url(proxy_url).is_err() {
                    bad += 1;
                    outcomes.insert(proxy_url.clone(), json!("bad"));
                    results.push(json!({ "url": proxy_url, "ok": false, "outcome": "bad", "error": "invalid_proxy_url" }));
                    continue;
                }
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
                        .timeout(std::time::Duration::from_millis(timeout_ms))
                        .send()
                        .await
                        .map(|r| r.status().as_u16())
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(st) if st < 500 => {
                        verified += 1;
                        results.push(
                            json!({ "url": proxy_url, "ok": true, "status": st, "latencyMs": ms }),
                        );
                    }
                    Ok(st) => {
                        bad += 1;
                        outcomes.insert(proxy_url.clone(), json!("bad"));
                        results.push(json!({ "url": proxy_url, "ok": false, "outcome": "bad", "status": st, "latencyMs": ms }));
                    }
                    Err(e) => {
                        dead += 1;
                        outcomes.insert(proxy_url.clone(), json!("dead"));
                        results.push(json!({ "url": proxy_url, "ok": false, "outcome": "dead", "error": e, "latencyMs": ms }));
                    }
                }
            }
            if !outcomes.is_empty()
                && let Some(zai) = settings
                    .as_object_mut()
                    .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            {
                let entry = zai.entry("proxyOutcomes").or_insert_with(|| json!({}));
                if !entry.is_object() {
                    *entry = json!({});
                }
                if let Some(map) = entry.as_object_mut() {
                    for (k, v) in outcomes {
                        map.insert(k, v);
                    }
                }
            }
            let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
            Some(ok_json(json!({
                "ok": true,
                "running": false,
                "tested": urls.len(),
                "verified": verified,
                "bad": bad,
                "dead": dead,
                "results": results,
            })))
        }
        (&Method::GET, "/admin/zai/doctor") => {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
            let res_path = |rel: &str| {
                exe_dir
                    .as_ref()
                    .map(|d| d.join(rel))
                    .filter(|p| p.exists())
                    .or_else(|| {
                        let p = std::path::PathBuf::from(rel);
                        p.exists().then_some(p)
                    })
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let gen_dir = res_path("resources/generator");
            let mail_worker = res_path("resources/mail-worker/src/index.js");
            let mint_script = res_path("vendor/captcha-mint/captcha-happy.ts");
            let python_exe = super::native_vpn_live::find_binary(if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            })
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
            Some(ok_json(json!({
                "ok": true,
                "platform": std::env::consts::OS,
                "canRunLocal": true,
                "pythonExe": python_exe,
                "genenvDir": "",
                "generatorDir": gen_dir,
                "mailWorkerPath": mail_worker,
                "mintScriptPath": mint_script,
                "displayMode": "desktop",
                "checks": [
                    {
                        "id": "zai-pool",
                        "label": "Z.ai native pool",
                        "ok": true,
                        "detail": format!(
                            "{} ready / {} total accounts (edge breaker: {})",
                            state.providers.zai.pool.ready_count(now),
                            state.providers.zai.pool.total_count(),
                            if state.providers.zai.edge_is_open(now) { "open" } else { "closed" },
                        ),
                    },
                    {
                        "id": "mail-worker",
                        "label": "Embedded Cloudflare mail worker",
                        "ok": true,
                        "detail": "Compiled natively into polygate-v2 (resources/mail-worker/src/index.js).",
                    },
                    {
                        "id": "python",
                        "label": "Python runtime (optional generator)",
                        "ok": !python_exe.is_empty(),
                        "detail": if python_exe.is_empty() { "Not found on PATH" } else { python_exe.as_str() },
                    }
                ],
                "checkedAt": now,
                "ready": state.providers.zai.pool.ready_count(now),
                "total": state.providers.zai.pool.total_count(),
                "breakerOpen": state.providers.zai.edge_is_open(now),
            })))
        }
        (&Method::GET, "/admin/zai/doctor/repair") => Some(ok_json(json!({
            "running": false,
            "action": "",
            "ok": false,
            "output": "",
            "error": "",
            "startedAt": 0,
            "finishedAt": 0,
        }))),
        (&Method::GET, "/admin/zai/client-sync") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(super::native_client_sync::inspect_kilo_config(
                &settings, None,
            )))
        }
        (&Method::POST, "/admin/zai/client-sync") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let custom_path = val
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from);
            let dry_run = val.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
            Some(ok_json(super::native_client_sync::sync_kilo_reasoning(
                &settings,
                custom_path.as_deref(),
                dry_run,
            )))
        }
        (&Method::POST, "/admin/zai/claim") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(super::native_zai_import::claim_account(state, &val).await)
        }
        (&Method::POST, "/admin/zai/generator/workers/password")
        | (&Method::POST, "/admin/zai/generator/workers/log")
        | (&Method::POST, "/admin/zai/generator/workers/open-log") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let started_at = val.get("startedAt").and_then(Value::as_u64);
            let action = path.rsplit('/').next().unwrap_or("");
            match state.zai_generator.worker_details(
                &state.backend.state_dir,
                id,
                started_at,
                action,
            ) {
                Ok(data) => {
                    let mut resp = ok_json(data);
                    resp.headers_mut().insert(
                        axum::http::header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    );
                    return Some(resp);
                }
                Err((409, msg)) => {
                    let mut resp =
                        super::direct::json_response(StatusCode::CONFLICT, json!({ "error": msg }));
                    resp.headers_mut().insert(
                        axum::http::header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    );
                    return Some(resp);
                }
                Err((400, msg)) => {
                    let mut resp = super::direct::json_response(
                        StatusCode::BAD_REQUEST,
                        json!({ "error": msg }),
                    );
                    resp.headers_mut().insert(
                        axum::http::header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    );
                    return Some(resp);
                }
                Err(_) => {}
            }
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let worker = settings
                .get("zai")
                .and_then(|z| z.get("workers"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|w| {
                        w.get("id").and_then(Value::as_str) == Some(id)
                            && started_at.is_none_or(|ts| {
                                w.get("startedAt").and_then(Value::as_u64) == Some(ts)
                            })
                    })
                });
            let Some(worker) = worker else {
                let mut resp = super::direct::json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "Worker is no longer available" }),
                );
                resp.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                return Some(resp);
            };
            let status = worker.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "running" || status == "stopped" {
                let mut resp = super::direct::json_response(
                    StatusCode::CONFLICT,
                    json!({ "error": "Wait for the worker to finish" }),
                );
                resp.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                return Some(resp);
            }
            let action = path.rsplit('/').next().unwrap_or("");
            let mut resp = if action == "password" {
                let pw = worker.get("password").and_then(Value::as_str).unwrap_or("");
                if pw.is_empty() {
                    super::direct::json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "No signup password was saved for this worker" }),
                    )
                } else {
                    ok_json(json!({ "password": pw }))
                }
            } else if action == "log" {
                let logs = worker.get("logs").cloned().unwrap_or(json!([]));
                ok_json(json!({ "id": id, "logs": logs }))
            } else {
                let log_path = worker.get("logFile").and_then(Value::as_str).unwrap_or("");
                if !log_path.is_empty() && std::path::Path::new(log_path).is_file() && cfg!(windows)
                {
                    let _ = open::that(log_path);
                    ok_json(json!({ "opened": true }))
                } else {
                    super::direct::json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "Worker log file is unavailable" }),
                    )
                }
            };
            resp.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store"),
            );
            Some(resp)
        }
        (&Method::GET, "/admin/zai/zcode-status") => {
            let home = std::env::var_os("ZCODE_DATA_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    if cfg!(windows) {
                        std::env::var_os("APPDATA")
                            .map(|p| std::path::PathBuf::from(p).join("ZCode"))
                    } else {
                        std::env::var_os("HOME")
                            .map(|p| std::path::PathBuf::from(p).join(".config").join("ZCode"))
                    }
                })
                .unwrap_or_default();
            let cred_path = home.join("v2").join("credentials.json");
            let global_path = home.join("data").join("globalState.json");
            let has_creds = cred_path.is_file();
            let installed = has_creds || global_path.is_file() || home.is_dir();
            let chip_kind = if installed { "installed" } else { "off" };
            let detail = if installed {
                "ZCode installed"
            } else {
                "ZCode not found"
            };
            Some(ok_json(json!({
                "ok": true,
                "found": installed,
                "installed": installed,
                "running": false,
                "loggedIn": false,
                "detected": false,
                "path": cred_path.to_string_lossy(),
                "count": 0,
                "email": "",
                "accountId": "",
                "expiresAt": 0,
                "error": "",
                "chipKind": chip_kind,
                "detail": detail,
            })))
        }
        (&Method::POST, "/admin/zai/doctor/repair") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            Some(super::native_zai_import::doctor_repair(state, &val))
        }
        (&Method::POST, "/admin/zai/import-app") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            Some(super::native_zai_import::import_app(state, &val))
        }
        (&Method::GET, "/admin/zai/login/status") => {
            Some(ok_json(state.providers.zai_login.status()))
        }
        (&Method::POST, "/admin/zai/login/cancel") => {
            Some(ok_json(state.providers.zai_login.cancel()))
        }
        (&Method::POST, "/admin/zai/login/start") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let prov_route = settings
                .get("providers")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
                })
                .and_then(|p| p.get("routeId"))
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
                        json!({ "state": "error", "status": "error", "error": e }),
                    ));
                }
            };
            let base = settings
                .get("providers")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
                })
                .and_then(|p| p.get("baseUrl"))
                .and_then(Value::as_str);
            Some(ok_json(
                state
                    .providers
                    .zai_login
                    .start(
                        &state.backend.client,
                        exit,
                        base,
                        state.backend.state_dir.clone(),
                        state.providers.zai.pool.clone(),
                    )
                    .await,
            ))
        }
        _ => None,
    }
}
