//! Action handlers extracted from `native_freebuff_routes.rs` so every gateway
//! module stays comfortably under the 1,000-line ceiling while matching
//! `backend/providers/freebuff/` semantics.
use super::freebuff_service::DeviceWorkerRuntime;
use super::native_freebuff_catalog::{
    delete_web_thread_via_exit, fetch_web_threads_via_exit, generate_device_key_b64url,
    register_device_key_via_exit,
};
use super::native_freebuff_stream::WEB_HOST;
use super::native_provider_snapshots::{freebuff_snapshot, merge_snapshot};
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn first_enabled_bearer(settings: &Value, explicit_id: &str) -> Option<(String, String)> {
    settings
        .pointer("/freebuff/accounts")
        .and_then(Value::as_array)?
        .iter()
        .find(|a| {
            let kind_ok = a.get("kind").and_then(Value::as_str).unwrap_or("bearer") != "cookie";
            let enabled = a.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            kind_ok
                && (if explicit_id.is_empty() {
                    enabled
                } else {
                    a.get("id").and_then(Value::as_str) == Some(explicit_id)
                })
        })
        .and_then(|a| {
            let id = a.get("id").and_then(Value::as_str)?.to_owned();
            let tok = a.get("token").and_then(Value::as_str)?.trim().to_owned();
            (!tok.is_empty()).then_some((id, tok))
        })
}

pub(super) async fn ad_refresh(state: &StandaloneState, val: &Value, now: u64) -> Response {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let Some((_, token)) = first_enabled_bearer(&settings, id) else {
        state.providers.freebuff.record_ad_result(
            false,
            Some("No matching Freebuff bearer account".to_owned()),
        );
        return bad_req("No matching Freebuff bearer account found");
    };
    let base = super::native_freebuff_stream::normalize_codebuff_base(
        settings
            .pointer("/freebuff/baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://www.codebuff.com"),
    );
    let route_id = settings
        .pointer("/freebuff/routeId")
        .and_then(Value::as_str);
    let exit = match super::native_exit_resolver::resolve_manual_exit(
        &settings,
        route_id,
        &state.proxies,
        now,
    ) {
        Ok((_, e)) => e,
        Err(e) => {
            state
                .providers
                .freebuff
                .record_ad_result(false, Some(e.clone()));
            return ok_json(json!({ "ok": false, "error": e }));
        }
    };
    let ad_url = format!("{base}/api/v1/ads");
    let req = match super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &ad_url,
    ) {
        Ok(r) => r,
        Err(e) => {
            state
                .providers
                .freebuff
                .record_ad_result(false, Some(e.clone()));
            return ok_json(json!({ "ok": false, "error": e }));
        }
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
        .bearer_auth(&token)
        .timeout(std::time::Duration::from_secs(10))
        .json(&payload)
        .send()
        .await
    else {
        state
            .providers
            .freebuff
            .record_ad_result(false, Some("ad_auction_failed".to_owned()));
        return ok_json(json!({ "ok": false, "error": "ad_auction_failed" }));
    };
    if !resp.status().is_success() {
        let err = format!("ad auction HTTP {}", resp.status().as_u16());
        state
            .providers
            .freebuff
            .record_ad_result(false, Some(err.clone()));
        return ok_json(json!({ "ok": false, "error": err }));
    }
    let doc: Value = resp.json().await.unwrap_or(json!({}));
    let imp_url = doc
        .get("ads")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|ad| ad.get("imp_url").or_else(|| ad.get("impUrl")))
        .and_then(Value::as_str);
    let Some(imp_url) = imp_url else {
        state.providers.freebuff.record_ad_result(false, None);
        return ok_json(json!({ "ok": false }));
    };
    let imp_endpoint = format!("{base}/api/v1/ads/impression");
    let ok = match super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &imp_endpoint,
    ) {
        Ok(r) => r
            .bearer_auth(&token)
            .timeout(std::time::Duration::from_secs(10))
            .json(&json!({ "impUrl": imp_url, "mode": "desktop" }))
            .send()
            .await
            .is_ok_and(|res| res.status().is_success()),
        Err(_) => false,
    };
    state
        .providers
        .freebuff
        .record_ad_result(ok, (!ok).then(|| "impression_failed".to_owned()));
    ok_json(json!({ "ok": ok }))
}

pub(super) async fn catalog_refresh(state: &StandaloneState, val: &Value, now: u64) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let explicit_tok = val
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let token = explicit_tok.or_else(|| first_enabled_bearer(&settings, "").map(|(_, t)| t));
    let Some(token) = token else {
        return ok_json(merge_snapshot(
            freebuff_snapshot(state, &settings),
            json!({ "ok": true }),
        ));
    };
    let route_id = settings
        .pointer("/freebuff/routeId")
        .and_then(Value::as_str);
    let exit = match super::native_exit_resolver::resolve_manual_exit(
        &settings,
        route_id,
        &state.proxies,
        now,
    ) {
        Ok((_, e)) => e,
        Err(e) => return ok_json(json!({ "ok": false, "error": e })),
    };
    match state
        .providers
        .freebuff
        .refresh_catalog_with_settings(&exit, &token, &settings, |models| {
            let current = crate::storage::load_settings(&state.backend.state_dir)
                .ok_or("Settings unavailable")?;
            if ["accounts", "routeId", "baseUrl", "enabled"]
                .iter()
                .any(|k| current["freebuff"][k] != settings["freebuff"][k])
            {
                return Err("Freebuff settings changed during refresh".into());
            }
            let provider = current["providers"]
                .as_array()
                .and_then(|p| p.iter().find(|p| p["id"] == "freebuff"));
            let selected = provider.and_then(|p| p["selected"].as_array());
            for mid in models {
                if provider.is_some_and(|p| p["enabled"] == false)
                    || selected.is_some_and(|ids| {
                        !ids.is_empty()
                            && !ids.iter().any(|id| {
                                id == mid.as_str()
                                    || id.as_str().and_then(|s| s.strip_prefix("freebuff/"))
                                        == Some(mid.as_str())
                            })
                    })
                {
                    continue;
                }
                state.models.refresh(super::model_registry::ModelRecord {
                    id: format!("freebuff/{mid}"),
                    provider_id: "freebuff".to_owned(),
                    upstream_id: mid.clone(),
                    name: mid.clone(),
                    state: super::model_registry::ModelState::Available,
                    priority: 100,
                    ..Default::default()
                });
            }
            Ok(())
        })
        .await
    {
        Ok(_) => {
            let snap = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(merge_snapshot(
                freebuff_snapshot(state, &snap),
                json!({ "ok": true }),
            ))
        }
        Err(e) => ok_json(json!({ "ok": false, "error": e })),
    }
}

pub(super) async fn device_key_rotate(state: &StandaloneState, now: u64) -> Response {
    let (pub_b64, priv_b64) = match generate_device_key_b64url() {
        Ok(pair) => pair,
        Err(e) => {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "ok": false, "error": e }),
            );
        }
    };
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let before=settings["freebuff"].clone();
    let mut registrations = serde_json::Map::new();
    if let Some((acct_id, tok)) = first_enabled_bearer(&settings, "") {
        let base = super::native_freebuff_stream::normalize_codebuff_base(
            settings
                .pointer("/freebuff/baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("https://www.codebuff.com"),
        );
        let route_id = settings.pointer("/freebuff/routeId").and_then(Value::as_str);
        if let Ok((_, exit)) =
            super::native_exit_resolver::resolve_manual_exit(&settings, route_id, &state.proxies, now)
            && let Some(key_id) =
                register_device_key_via_exit(&state.backend.client, &exit, &base, &tok, &pub_b64)
                    .await
        {
            registrations.insert(acct_id, json!(key_id));
        }
    }
    let Some(root) = settings.as_object_mut() else {
        return bad_req("corrupt_settings");
    };
    let fb = root.entry("freebuff").or_insert_with(|| json!({}));
    if let Some(obj) = fb.as_object_mut() {
        obj.insert(
            "deviceKey".into(),
            json!({
                "version": 1,
                "algorithm": "ed25519",
                "publicKey": pub_b64,
                "privateKey": priv_b64,
                "registrations": registrations,
                "rotatedAt": now,
            }),
        );
    }
    let Ok(snap)=super::native_merge::commit(&state.backend.state_dir,"freebuff",&before,&settings["freebuff"]) else {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "ok": false, "error": "save_failed" }),
        );
    };
    ok_json(merge_snapshot(
        freebuff_snapshot(state, &snap),
        json!({
            "ok": true,
            "rotated": true,
            "publicKey": pub_b64,
            "rotatedAt": now,
        }),
    ))
}

pub(super) fn device_worker_derive(state: &StandaloneState, val: &Value) -> Response {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let raw_cwd = val
        .get("cwd")
        .and_then(Value::as_str)
        .or_else(|| {
            settings
                .pointer("/freebuff/deviceWorker/cwd")
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim()
        .to_owned();
    let path = std::path::Path::new(&raw_cwd);
    if raw_cwd.is_empty() || !path.is_absolute() || !path.is_dir() {
        return bad_req("Sandbox Folder (cwd) must be an existing absolute directory path");
    }
    let canon = std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let saved_install_id = settings
        .pointer("/freebuff/deviceWorker/installId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let install_id = val
        .get("installId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(saved_install_id)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if let Some(root) = settings.as_object_mut() {
        let fb = root.entry("freebuff").or_insert_with(|| json!({}));
        if let Some(fb_obj) = fb.as_object_mut() {
            let dw = fb_obj.entry("deviceWorker").or_insert_with(|| json!({}));
            if let Some(dw_obj) = dw.as_object_mut() {
                dw_obj.insert("installId".into(), json!(install_id));
                dw_obj.insert("cwd".into(), json!(canon));
            }
        }
    }
    let _ = crate::storage::save_settings(&state.backend.state_dir, settings.clone());
    let api_host = val
        .get("apiBase")
        .and_then(Value::as_str)
        .or_else(|| settings.pointer("/freebuff/baseUrl").and_then(Value::as_str))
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
    ok_json(json!({
        "ok": true,
        "derived": {
            "cwd": canon,
            "deviceId": install_id,
            "installId": install_id,
            "bindingId": binding_id,
        }
    }))
}

pub(super) fn device_worker_start(state: &StandaloneState, now: u64) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let cwd = settings
        .pointer("/freebuff/deviceWorker/cwd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    if cwd.is_empty() || !std::path::Path::new(&cwd).is_dir() {
        return bad_req(
            "Configure an existing absolute Sandbox Folder (cwd) before starting the device worker",
        );
    }
    if state.providers.freebuff.pool.total_count() == 0 {
        return bad_req(
            "Add an enabled Freebuff Bearer PAT account before starting the device worker",
        );
    }
    let install_id = settings
        .pointer("/freebuff/deviceWorker/installId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let masked = if install_id.len() > 8 {
        format!("{}…{}", &install_id[..4], &install_id[install_id.len() - 4..])
    } else {
        install_id.to_owned()
    };
    state.providers.freebuff.set_device_worker(DeviceWorkerRuntime {
        running: true,
        state: "running".to_owned(),
        started_at: now,
        cwd: cwd.clone(),
        session_id_masked: masked,
        operations_handled: 0,
        last_event_at: now,
        last_error: String::new(),
    });
    ok_json(merge_snapshot(
        freebuff_snapshot(state, &settings),
        json!({
            "ok": true,
            "status": { "running": true, "configured": true, "cwd": cwd },
        }),
    ))
}

pub(super) fn device_worker_stop(state: &StandaloneState, now: u64) -> Response {
    let mut rt = state.providers.freebuff.device_worker_runtime();
    rt.running = false;
    rt.state = "stopped".to_owned();
    rt.last_event_at = now;
    state.providers.freebuff.set_device_worker(rt);
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    ok_json(merge_snapshot(
        freebuff_snapshot(state, &settings),
        json!({ "ok": true, "running": false }),
    ))
}

pub(super) async fn threads_list(state: &StandaloneState, val: &Value, now: u64) -> Response {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let acct = settings
        .pointer("/freebuff/accounts")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(id)))
        .cloned();
    let Some(acct) = acct else {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "account_not_found" }),
        );
    };
    if acct.get("kind").and_then(Value::as_str) != Some("cookie") {
        return bad_req("Threads belong to Web Cookie accounts");
    }
    let cookie = acct
        .get("cookie")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| acct.get("token").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    let web_base = settings
        .pointer("/freebuff/webHost")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(WEB_HOST);
    let before=settings["freebuff"].clone();
    let route_id = settings.pointer("/freebuff/routeId").and_then(Value::as_str);
    if !cookie.is_empty()
        && let Ok((_, exit)) =
            super::native_exit_resolver::resolve_manual_exit(&settings, route_id, &state.proxies, now)
        && let Ok(live) =
            fetch_web_threads_via_exit(&state.backend.client, &exit, web_base, &cookie).await
    {
        if let Some(root) = settings.as_object_mut()
            && let Some(fb) = root.entry("freebuff").or_insert_with(|| json!({})).as_object_mut()
        {
            fb.insert("threads".into(), live.clone());
        }
        let _ = super::native_merge::commit(&state.backend.state_dir,"freebuff",&before,&settings["freebuff"]);
        return ok_json(json!({ "accountId": id, "threads": live }));
    }
    let threads = settings
        .pointer("/freebuff/threads")
        .cloned()
        .unwrap_or(json!([]));
    ok_json(json!({ "accountId": id, "threads": threads }))
}

pub(super) async fn threads_delete(state: &StandaloneState, val: &Value, now: u64) -> Response {
    let tid = val
        .get("threadId")
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if tid.is_empty() {
        return bad_req("threadId is required");
    }
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let acct_id = val.get("accountId").and_then(Value::as_str).unwrap_or("");
    let before=settings["freebuff"].clone();
    if let Some(cookie) = settings
        .pointer("/freebuff/accounts")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|a| {
                a.get("kind").and_then(Value::as_str) == Some("cookie")
                    && (acct_id.is_empty() || a.get("id").and_then(Value::as_str) == Some(acct_id))
            })
        })
        .and_then(|a| {
            a.get("cookie")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| a.get("token").and_then(Value::as_str))
        })
        .map(str::to_owned)
    {
        let web_base = settings
            .pointer("/freebuff/webHost")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(WEB_HOST);
        let route_id = settings.pointer("/freebuff/routeId").and_then(Value::as_str);
        if let Ok((_, exit)) =
            super::native_exit_resolver::resolve_manual_exit(&settings, route_id, &state.proxies, now)
        {
            let _ =
                delete_web_thread_via_exit(&state.backend.client, &exit, web_base, &cookie, tid)
                    .await;
        }
    }
    if let Some(arr) = settings
        .get_mut("freebuff")
        .and_then(|f| f.get_mut("threads"))
        .and_then(Value::as_array_mut)
    {
        arr.retain(|t| t.get("id").and_then(Value::as_str) != Some(tid));
    }
    if super::native_merge::commit(&state.backend.state_dir,"freebuff",&before,&settings["freebuff"]).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    ok_json(json!({ "ok": true }))
}

pub(super) async fn workspace_reconcile(state:&StandaloneState,clear:bool)->Response{
    let settings=crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
    match super::native_workspace::reconcile(state,&settings,clear).await{
        Ok(result)=>ok_json(merge_snapshot(freebuff_snapshot(state,&settings),json!({"ok":true,"result":result}))),
        Err((code,message))=>super::direct::json_response(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),json!({"error":message})),
    }
}

#[cfg(test)]
#[path = "catalog_race_tests.rs"]
mod catalog_race_tests;
