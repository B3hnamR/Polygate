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

fn pct_decode(raw: &str) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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
        (&Method::POST, "/admin/zai/account/password") => {
            let val = match read_json(body).await { Ok(v) => v, Err(r) => return Some(r) };
            let id = val.get("id").or_else(|| val.get("uid")).and_then(Value::as_str).unwrap_or("");
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let pw = s.pointer("/zai/accounts").and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|a| a.get("id").or_else(|| a.get("uid")).and_then(Value::as_str) == Some(id)))
                .and_then(|a| a.get("password").and_then(Value::as_str))
                .filter(|p| !p.is_empty());
            let mut resp = match pw {
                Some(p) => ok_json(json!({ "password": p })),
                None => super::direct::json_response(StatusCode::NOT_FOUND, json!({ "error": "No signup password was saved for this account" })),
            };
            resp.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
            Some(resp)
        }
        (&Method::POST, "/admin/zai/account") => {
            let val = match read_json(body).await { Ok(v) => v, Err(r) => return Some(r) };
            let Some(obj) = val.as_object() else { return Some(bad_req("bad_json")); };
            match super::native_zai_balance::update_zai_account(state, obj) {
                Ok(sum) => Some(ok_json(sum)),
                Err("not_found") => {
                    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else { return Some(bad_req("no_settings")); };
                    if let Err(e) = account_store::upsert_account(&mut settings, "zai", obj) { return Some(bad_req(e)); }
                    account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
                    Some(save_settings(state, settings))
                }
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, p) if p.starts_with("/admin/zai/accounts/") && p.ends_with("/claim-start") => {
            let raw_id = p.trim_start_matches("/admin/zai/accounts/").trim_end_matches("/claim-start");
            let id = pct_decode(raw_id);
            let mut val = read_json(body).await.unwrap_or(json!({}));
            if let Some(o) = val.as_object_mut() { o.insert("id".into(), json!(id)); }
            Some(super::native_zai_claims::claim_account(state, &val).await)
        }
        (&Method::GET, p) if p.starts_with("/admin/zai/accounts/") && p.ends_with("/export") => {
            let raw_id = p.trim_start_matches("/admin/zai/accounts/").trim_end_matches("/export");
            let id = pct_decode(raw_id);
            Some(super::native_zai_import::export_zai_account(state, Some(&id)))
        }
        (&Method::GET, "/admin/zai/export") => {
            Some(super::native_zai_import::export_zai_account(state, None))
        }
        (&Method::POST, "/admin/zai/breaker/reset") => {
            state.providers.zai.reset_edge_breaker();
            Some(ok_json(json!({
                "ok": true,
                "open": state.providers.zai.edge_is_open(now),
            })))
        }
        (&Method::POST, "/admin/zai/refresh") | (&Method::POST, "/admin/zai/refresh-all") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let target_id = if path.ends_with("/refresh") {
                val.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
            } else {
                None
            };
            Some(super::native_zai_import::refresh_accounts(state, target_id, now).await)
        }
        (&Method::GET, "/admin/zai/claims/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let base = super::native_zai_import::public_claims_status(&s);
            Some(ok_json(super::native_zai_batch::claims_status_overlay(
                state, base,
            )))
        }
        (&Method::POST, "/admin/zai/claims/schedule") => {
            let v = match read_json(body).await { Ok(v) => v, Err(r) => return Some(r) };
            if v.get("runNow").and_then(Value::as_bool) == Some(true) {
                return Some(super::native_zai_batch::handle_claims_action(state, "start", &json!({ "forceDirect": true })).await);
            }
            Some(update_zai_section(state, "claimSchedule", v))
        }
        (&Method::POST, "/admin/zai/claims/start") => {
            let v = read_json(body).await.unwrap_or(json!({}));
            Some(super::native_zai_batch::handle_claims_action(state, "start", &v).await)
        }
        (&Method::POST, "/admin/zai/claims/stop") => {
            Some(super::native_zai_batch::handle_claims_action(state, "stop", &json!({})).await)
        }
        (&Method::POST, "/admin/zai/captcha/config") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "captcha", v))
        }
        (&Method::GET, "/admin/zai/captcha/status") => {
            Some(super::native_zai_batch::captcha_status(state))
        }
        (&Method::GET, "/admin/zai/autogen") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let snap = super::native_zai_import::public_autogen_snapshot(&s);
            Some(ok_json(json!({
                "status": super::native_zai_batch::autogen_status_overlay(state, snap),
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
            if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
                if let Some(z) = settings.get_mut("zai").and_then(Value::as_object_mut)
                    && let Some(g) = z.get_mut("generator").and_then(Value::as_object_mut)
                {
                    g.remove("autoGenerate");
                }
                let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let snap = super::native_zai_import::public_autogen_snapshot(&s);
            Some(ok_json(json!({
                "ok": true,
                "savedConfig": super::native_zai_import::public_autogen_config(&s),
                "status": super::native_zai_batch::autogen_status_overlay(state, snap),
            })))
        }
        (&Method::POST, "/admin/zai/autogen/pause")
        | (&Method::POST, "/admin/zai/autogen/reset")
        | (&Method::POST, "/admin/zai/autogen/resume")
        | (&Method::POST, "/admin/zai/autogen/start")
        | (&Method::POST, "/admin/zai/autogen/stop") => {
            let action = path.rsplit('/').next().unwrap_or("stop");
            if action == "start"
                && let Ok(v) = read_json(body).await
                && v.as_object().is_some_and(|m| !m.is_empty())
            {
                let _ = update_zai_section(state, "autogen", v);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(super::native_zai_batch::handle_autogen_action(state, action, &s))
        }
        (&Method::GET, "/admin/zai/generator") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mut snap = super::native_zai_import::public_generator_snapshot(state, &s);
            let ag_base = super::native_zai_import::public_autogen_snapshot(&s);
            let ag_live = super::native_zai_batch::autogen_status_overlay(state, ag_base);
            if let Some(obj) = snap.as_object_mut() {
                obj.insert("autogen".into(), ag_live);
            }
            Some(ok_json(snap))
        }
        (&Method::POST, "/admin/zai/generator/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let (Some(root), Some(patch)) = (settings.as_object_mut(), v.as_object()) {
                let gen_slot = root
                    .entry("zai")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .unwrap()
                    .entry("generator")
                    .or_insert_with(|| json!({}));
                if let Some(go) = gen_slot.as_object_mut() {
                    for (k, val) in patch {
                        if k == "options" && val.is_object() {
                            let slot = go.entry("options").or_insert_with(|| json!({}));
                            super::native_zai_batch::merge_json(slot, val.clone());
                        } else if k == "aiJudge" && let Some(jpatch) = val.as_object() {
                            let slot = go.entry("aiJudge").or_insert_with(|| json!({}));
                            if let Some(dst) = slot.as_object_mut() {
                                for (jk, jv) in jpatch {
                                    if jk == "apiKey"
                                        && jv.as_str() == Some(super::native_zai_client::MASK)
                                    {
                                        continue;
                                    }
                                    dst.insert(jk.clone(), jv.clone());
                                }
                            }
                        } else {
                            go.insert(k.clone(), val.clone());
                        }
                    }
                }
            }
            let snap = super::native_zai_import::public_generator_settings(&settings);
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            Some(ok_json(json!({ "ok": true, "settings": snap })))
        }
        (&Method::POST, "/admin/zai/generator/stop") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let id = val.get("id").and_then(Value::as_str);
            if let Some(wid) = id {
                state.captcha_cards.clear_worker(wid);
            } else {
                for w in state.zai_generator.list_workers() {
                    if let Some(wid) = w.get("id").and_then(Value::as_str) {
                        state.captcha_cards.clear_worker(wid);
                    }
                }
            }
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
            let hub_url = super::native_zai_generator::normalize_hub_url(
                &state.backend.address,
                &state.backend.url,
            );
            match state.zai_generator.start_manual_with_pool_and_cards(
                &state.backend.state_dir,
                &settings,
                &val,
                &hub_url,
                &state.backend.admin_token,
                Some(state.providers.zai.pool.clone()),
                Some(state.captcha_cards.clone()),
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
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let base = super::native_zai_client::zai_base_url(&settings);
            let ver = super::native_zai_client::zai_client_version(&settings);
            let (imported, emails, _, _) =
                super::native_zai_generator::register_disk_results_live(
                    &state.backend.client,
                    &state.backend.state_dir,
                    None,
                    &base,
                    &ver,
                    Some(&state.providers.zai.pool),
                )
                .await;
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
            let _ = std::fs::remove_file(
                super::native_zai_generator::generator_output_dir(&state.backend.state_dir)
                    .join("blocked_domains.txt"),
            );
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
        (&Method::POST, "/admin/zai/mail/delivery") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) = super::native_zai_batch::check_mail_delivery(state, "zai", &val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::GET, "/admin/zai/mail/delivery") => {
            Some(super::native_zai_batch::mail_delivery_get(state, "zai"))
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
        (&Method::GET, "/admin/zai/proxies") => Some(super::native_zai_proxies::get_proxies(state)),
        (&Method::POST, "/admin/zai/proxies/clear") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let which = val.get("which").and_then(Value::as_str).unwrap_or("all");
            Some(super::native_zai_proxies::clear_proxies(
                &state.backend.state_dir,
                which,
            ))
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
            Some(super::native_zai_proxies::stop_verify(&state.backend.state_dir))
        }
        (&Method::POST, "/admin/zai/proxies/verify") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            Some(super::native_zai_proxies::start_verify(state, &val).await)
        }
        (&Method::GET, "/admin/zai/doctor") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let mut report =
                super::native_zai_doctor::run_doctor(&state.backend.state_dir, &settings, true);
            if let Some(obj) = report.as_object_mut() {
                obj.insert("ready".into(), json!(state.providers.zai.pool.ready_count(now)));
                obj.insert("total".into(), json!(state.providers.zai.pool.total_count()));
                obj.insert("breakerOpen".into(), json!(state.providers.zai.edge_is_open(now)));
            }
            Some(ok_json(report))
        }
        (&Method::GET, "/admin/zai/doctor/repair") => {
            Some(ok_json(super::native_zai_doctor::repair_status()))
        }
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
            Some(super::native_zai_claims::claim_account(state, &val).await)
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
                let raw_log = worker
                    .get("logs")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .or_else(|| worker.get("log").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_default();
                let redacted = super::native_zai_client::redact_jwt_lines(
                    &super::native_zai_generator::strip_ansi(&raw_log),
                    true,
                );
                ok_json(json!({ "ok": true, "id": id, "log": redacted }))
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
            Some(ok_json(super::native_zai_import::zcode_status()))
        }
        (&Method::POST, "/admin/zai/doctor/repair") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            Some(super::native_zai_doctor::doctor_repair(state, &val))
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
