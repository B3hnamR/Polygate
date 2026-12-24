//! Runtime state controllers for Z.ai Auto Generate (`POST /admin/zai/autogen/*`)
//! and Z.ai batch claims (`POST /admin/zai/claims/{start,stop}`), plus shared
//! shallow JSON merge helper so partial patches never wipe sibling settings fields.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Shallow-merges `patch` into `slot` when both are JSON objects; otherwise replaces `slot`.
pub fn merge_json(slot: &mut Value, patch: Value) {
    match (slot.as_object_mut(), patch) {
        (Some(dst), Value::Object(src)) => {
            for (k, v) in src {
                dst.insert(k, v);
            }
        }
        (_, other) => *slot = other,
    }
}

#[derive(Clone, Default)]
struct AutogenRuntime {
    status: String,
    reason: String,
    started_at: u64,
    finished_at: u64,
    events: Vec<Value>,
}

#[derive(Clone, Default)]
struct ClaimsRuntime {
    running: bool,
    started_at: u64,
    finished_at: u64,
    total: usize,
    done: usize,
    current_email: String,
    last_error: String,
    batch_error: String,
    results: Vec<Value>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct BatchRegistry {
    autogen: HashMap<PathBuf, AutogenRuntime>,
    claims: HashMap<PathBuf, ClaimsRuntime>,
}

fn registry() -> &'static Mutex<BatchRegistry> {
    static REG: OnceLock<Mutex<BatchRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(BatchRegistry::default()))
}

fn push_event(rt: &mut AutogenRuntime, level: &str, message: String) {
    let id = rt.events.len() as u64 + 1;
    rt.events.push(json!({
        "id": id,
        "ts": now_ms(),
        "level": level,
        "message": message,
    }));
    if rt.events.len() > 100 {
        let drop_n = rt.events.len() - 100;
        rt.events.drain(0..drop_n);
    }
}

fn spawn_autogen_monitor(
    state: StandaloneState,
    cfg: Value,
    hub_url: String,
    opts: Value,
    mut current_ids: Vec<String>,
) {
    tokio::spawn(async move {
        let timeout_ms = cfg
            .get("timeoutSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(900)
            .max(60)
            .saturating_mul(1000);
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let now = now_ms();
            let workers = state.zai_generator.list_workers();
            for wid in &current_ids {
                if let Some(w) = workers
                    .iter()
                    .find(|x| x.get("id").and_then(Value::as_str) == Some(wid.as_str()))
                    && w.get("status").and_then(Value::as_str) == Some("running")
                    && let Some(started) = w.get("startedAt").and_then(Value::as_u64)
                    && now.saturating_sub(started) > timeout_ms
                {
                    let _ = state.zai_generator.stop(Some(wid));
                    state.captcha_cards.clear_worker(wid);
                }
            }
            let workers = state.zai_generator.list_workers();
            let any_running = current_ids.iter().any(|wid| {
                workers.iter().any(|w| {
                    w.get("id").and_then(Value::as_str) == Some(wid.as_str())
                        && w.get("status").and_then(Value::as_str) == Some("running")
                })
            });
            if any_running {
                continue;
            }
            let (keep_going, run_id) = super::native_zai_autogen::with_controller(
                &state.backend.state_dir,
                &cfg,
                |c| {
                    for wid in &current_ids {
                        let w = workers
                            .iter()
                            .find(|x| x.get("id").and_then(Value::as_str) == Some(wid.as_str()));
                        let cat = w
                            .and_then(|x| x.get("category"))
                            .and_then(Value::as_str)
                            .unwrap_or("failed");
                        let aid = w
                            .and_then(|x| x.get("accountId"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        c.record_attempt_finished(wid, cat, aid);
                    }
                    (
                        c.status == "running" && c.budget_remaining() && !c.target_reached(),
                        c.run_id.clone(),
                    )
                },
            );
            if !keep_going {
                break;
            }
            let cooldown_s = cfg
                .get("cooldownSeconds")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .min(600);
            tokio::time::sleep(std::time::Duration::from_secs(cooldown_s)).await;
            let still_active = super::native_zai_autogen::with_controller(
                &state.backend.state_dir,
                &cfg,
                |c| c.status == "running" && c.budget_remaining() && !c.target_reached(),
            );
            if !still_active {
                break;
            }
            let latest = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let meta = super::native_zai_generator::AutogenWorkerMeta {
                run_id,
                attempt_id: String::new(),
                route_policy: cfg
                    .get("ipMode")
                    .and_then(Value::as_str)
                    .unwrap_or("spread")
                    .to_owned(),
                route_file: state
                    .backend
                    .state_dir
                    .join("zai")
                    .join("zai-autogen.json")
                    .to_string_lossy()
                    .into_owned(),
            };
            match state.zai_generator.start_worker_inner(
                &state.backend.state_dir,
                &latest,
                &opts,
                &hub_url,
                &state.backend.admin_token,
                Some(state.providers.zai.pool.clone()),
                Some(state.backend.client.clone()),
                "autogen",
                Some(state.captcha_cards.clone()),
                Some(meta),
            ) {
                Ok(next_ids) => {
                    super::native_zai_autogen::with_controller(
                        &state.backend.state_dir,
                        &cfg,
                        |c| {
                            c.record_attempts_started(&next_ids);
                        },
                    );
                    current_ids = next_ids;
                }
                Err(e) => {
                    super::native_zai_autogen::with_controller(
                        &state.backend.state_dir,
                        &cfg,
                        |c| c.fail(e),
                    );
                    break;
                }
            }
        }
    });
}

fn autogen_hub_url(state: &StandaloneState) -> String {
    super::native_zai_generator::normalize_hub_url(&state.backend.address, &state.backend.url)
}

fn autogen_worker_opts(cfg: &Value) -> Value {
    json!({
        "count": cfg.get("concurrency").and_then(Value::as_u64).unwrap_or(1).clamp(1, 8),
        "captcha": cfg.get("captcha").and_then(Value::as_str).unwrap_or("ai"),
        "ipSources": cfg.get("ipSources").cloned().unwrap_or_else(|| json!(["direct"])),
        "vpnMode": cfg.get("ipMode").and_then(Value::as_str).unwrap_or("spread"),
        "vpnPick": cfg.get("ipPick").and_then(Value::as_str).unwrap_or(""),
        "browserDisplay": if cfg.get("browserDisplay").and_then(Value::as_str) == Some("background") { "headless" } else { "auto" },
        "claimStart": true,
    })
}

pub fn handle_autogen_action(state: &StandaloneState, action: &str, settings: &Value) -> Response {
    let key = &state.backend.state_dir;
    let cfg = super::native_zai_import::public_autogen_config(settings);
    let snap = super::native_zai_autogen::with_controller(key, &cfg, |ctrl| {
        match action {
            "start" => {
                if super::native_zai_generator::find_generator_dir(settings).is_none() {
                    ctrl.fail("resources/generator/main.py not found.".into());
                    return ctrl.snapshot(&cfg);
                }
                let hub_url = autogen_hub_url(state);
                let opts = autogen_worker_opts(&cfg);
                if let Err(e) = ctrl.start(cfg.clone()) {
                    ctrl.push_event("warn", e.1, None);
                    return ctrl.snapshot(&cfg);
                }
                let meta = super::native_zai_generator::AutogenWorkerMeta {
                    run_id: ctrl.run_id.clone(),
                    attempt_id: String::new(),
                    route_policy: cfg
                        .get("ipMode")
                        .and_then(Value::as_str)
                        .unwrap_or("spread")
                        .to_owned(),
                    route_file: state
                        .backend
                        .state_dir
                        .join("zai")
                        .join("zai-autogen.json")
                        .to_string_lossy()
                        .into_owned(),
                };
                match state.zai_generator.start_worker_inner(
                    &state.backend.state_dir,
                    settings,
                    &opts,
                    &hub_url,
                    &state.backend.admin_token,
                    Some(state.providers.zai.pool.clone()),
                    Some(state.backend.client.clone()),
                    "autogen",
                    Some(state.captcha_cards.clone()),
                    Some(meta),
                ) {
                    Ok(ids) => {
                        let first_id = ids.first().cloned().unwrap_or_default();
                        ctrl.record_attempts_started(&ids);
                        ctrl.push_event(
                            "info",
                            format!("Spawned {} autogen worker(s).", ids.len()),
                            (!first_id.is_empty()).then_some(first_id.as_str()),
                        );
                        let _ = ctrl.save_journal();
                        spawn_autogen_monitor(state.clone(), cfg.clone(), hub_url, opts, ids);
                    }
                    Err(e) => {
                        ctrl.fail(e);
                    }
                }
            }
            "pause" => {
                let _ = ctrl.pause("user_paused");
            }
            "resume" => {
                let _ = ctrl.resume();
                if ctrl.status == "running" && !state.zai_generator.is_running() {
                    let hub_url = autogen_hub_url(state);
                    let opts = autogen_worker_opts(&cfg);
                    let meta = super::native_zai_generator::AutogenWorkerMeta {
                        run_id: ctrl.run_id.clone(),
                        attempt_id: String::new(),
                        route_policy: cfg
                            .get("ipMode")
                            .and_then(Value::as_str)
                            .unwrap_or("spread")
                            .to_owned(),
                        route_file: state
                            .backend
                            .state_dir
                            .join("zai")
                            .join("zai-autogen.json")
                            .to_string_lossy()
                            .into_owned(),
                    };
                    match state.zai_generator.start_worker_inner(
                        &state.backend.state_dir,
                        settings,
                        &opts,
                        &hub_url,
                        &state.backend.admin_token,
                        Some(state.providers.zai.pool.clone()),
                        Some(state.backend.client.clone()),
                        "autogen",
                        Some(state.captcha_cards.clone()),
                        Some(meta),
                    ) {
                        Ok(ids) => {
                            ctrl.record_attempts_started(&ids);
                            spawn_autogen_monitor(state.clone(), cfg.clone(), hub_url, opts, ids);
                        }
                        Err(e) => ctrl.fail(e),
                    }
                }
            }
            "stop" => {
                let _ = state.zai_generator.stop(None);
                ctrl.stop();
            }
            "reset" => {
                let _ = state.zai_generator.stop(None);
                let _ = ctrl.reset();
            }
            _ => {}
        }
        ctrl.snapshot(&cfg)
    });
    super::direct::json_response(StatusCode::OK, snap)
}

pub fn autogen_status_overlay(state: &StandaloneState, base: Value) -> Value {
    let cfg = base.get("config").cloned().unwrap_or_else(|| json!({}));
    super::native_zai_autogen::with_controller(&state.backend.state_dir, &cfg, |ctrl| {
        ctrl.snapshot(&cfg)
    })
}

pub fn claims_status_overlay(state: &StandaloneState, mut base: Value) -> Value {
    if let Ok(guard) = registry().lock()
        && let Some(rt) = guard.claims.get(&state.backend.state_dir)
    {
        if let Some(root) = base.as_object_mut() {
            root.insert("running".into(), json!(rt.running));
        }
        if let Some(batch) = base.get_mut("batch").and_then(Value::as_object_mut) {
            let stop_req = rt.cancel.load(Ordering::SeqCst);
            let succeeded = rt
                .results
                .iter()
                .filter(|r| r.get("ok").and_then(Value::as_bool) == Some(true))
                .count();
            let already_claimed = rt
                .results
                .iter()
                .filter(|r| r.get("alreadyClaimed").and_then(Value::as_bool) == Some(true))
                .count();
            let needs_captcha = rt
                .results
                .iter()
                .filter(|r| r.get("needsCaptcha").and_then(Value::as_bool) == Some(true))
                .count();
            let failed = rt.results.len().saturating_sub(succeeded);
            batch.insert("running".into(), json!(rt.running));
            batch.insert("stopRequested".into(), json!(stop_req));
            batch.insert("startedAt".into(), json!(rt.started_at));
            batch.insert("finishedAt".into(), json!(rt.finished_at));
            batch.insert("total".into(), json!(rt.total));
            batch.insert("done".into(), json!(rt.done));
            batch.insert("succeeded".into(), json!(succeeded));
            batch.insert("alreadyClaimed".into(), json!(already_claimed));
            batch.insert("needsCaptcha".into(), json!(needs_captcha));
            batch.insert("failed".into(), json!(failed));
            batch.insert("currentEmail".into(), json!(rt.current_email));
            batch.insert("lastError".into(), json!(rt.last_error));
            batch.insert("batchError".into(), json!(rt.batch_error));
            batch.insert("results".into(), json!(rt.results));
        }
    }
    base
}

pub async fn handle_claims_action(state: &StandaloneState, action: &str, opts: &Value) -> Response {
    let key = state.backend.state_dir.clone();
    if action == "stop" {
        if let Ok(mut guard) = registry().lock()
            && let Some(rt) = guard.claims.get_mut(&key)
        {
            rt.cancel.store(true, Ordering::SeqCst);
            rt.running = false;
            rt.finished_at = now_ms();
        }
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "ok": true, "running": false }),
        );
    }
    let dry_run = opts.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    let force_direct = opts.get("forceDirect").and_then(Value::as_bool).unwrap_or(true);
    let include_claimed = opts
        .get("includeAlreadyClaimed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let daily_only = opts.get("dailyOnly").and_then(Value::as_bool).unwrap_or(false);
    let plan_id = opts
        .get("planId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let ids: Vec<String> = settings
        .get("zai")
        .and_then(|z| z.get("accounts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                .filter(|a| {
                    include_claimed
                        || daily_only
                        || !plan_id.is_empty()
                        || a.get("startPlanClaimedAt")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            == 0
                })
                .filter_map(|a| {
                    a.get("id")
                        .or_else(|| a.get("uid"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let Ok(mut guard) = registry().lock() else {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "batch_state_poisoned" }),
            );
        };
        if guard.claims.get(&key).is_some_and(|r| r.running) {
            return super::direct::json_response(
                StatusCode::CONFLICT,
                json!({ "ok": false, "error": "Batch claim run already in progress." }),
            );
        }
        guard.claims.insert(
            key.clone(),
            ClaimsRuntime {
                running: !ids.is_empty(),
                started_at: now_ms(),
                finished_at: if ids.is_empty() { now_ms() } else { 0 },
                total: ids.len(),
                done: 0,
                current_email: String::new(),
                last_error: String::new(),
                batch_error: String::new(),
                results: Vec::new(),
                cancel: cancel.clone(),
            },
        );
    }
    if ids.is_empty() {
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "ok": true, "running": false, "total": 0 }),
        );
    }
    let total = ids.len();
    let st = state.clone();
    tokio::spawn(async move {
        for id in ids {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            let email_hint = crate::storage::load_settings(&st.backend.state_dir)
                .and_then(|s| {
                    s.pointer("/zai/accounts")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter()
                                .find(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        })
                        .and_then(|a| {
                            a.get("email")
                                .or_else(|| a.get("name"))
                                .and_then(Value::as_str)
                        })
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| id.clone());
            if let Ok(mut guard) = registry().lock()
                && let Some(rt) = guard.claims.get_mut(&key)
            {
                rt.current_email = email_hint.clone();
            }
            let resp = super::native_zai_claims::claim_account(
                &st,
                &json!({
                    "id": id,
                    "dryRun": dry_run,
                    "forceDirect": force_direct,
                    "planId": plan_id,
                    "dailyOnly": daily_only,
                }),
            )
            .await;
            let status_code = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 128 * 1024)
                .await
                .unwrap_or_default();
            let doc: Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
            let ok = status_code < 400 && doc.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let claimed = doc.get("claimed").and_then(Value::as_bool).unwrap_or(ok);
            let already = doc.get("alreadyClaimed").and_then(Value::as_bool).unwrap_or(false);
            let needs_cap = doc.get("needsCaptcha").and_then(Value::as_bool).unwrap_or(false);
            let route_prob = doc.get("routeProblem").and_then(Value::as_bool).unwrap_or(false);
            let err_str = doc
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if let Ok(mut guard) = registry().lock()
                && let Some(rt) = guard.claims.get_mut(&key)
            {
                rt.done += 1;
                if !ok && !err_str.is_empty() {
                    rt.last_error = err_str.clone();
                }
                rt.results.push(json!({
                    "id": id,
                    "accountId": doc.get("accountId").and_then(Value::as_str).unwrap_or(&id),
                    "email": doc.get("email").and_then(Value::as_str).unwrap_or(&email_hint),
                    "ok": ok,
                    "claimed": claimed,
                    "alreadyClaimed": already,
                    "needsCaptcha": needs_cap,
                    "routeProblem": route_prob,
                    "plans": doc.get("plans").cloned().unwrap_or_else(|| json!([])),
                    "granted": doc.get("granted").cloned().unwrap_or_else(|| json!([])),
                    "offers": doc.get("offers").cloned().unwrap_or_else(|| json!([])),
                    "route": doc.get("route").cloned().unwrap_or_else(|| json!("")),
                    "code": doc.get("code").cloned().unwrap_or(Value::Null),
                    "status": status_code,
                    "error": if err_str.is_empty() { Value::Null } else { json!(err_str) },
                    "at": now_ms(),
                }));
            }
        }
        if let Ok(mut guard) = registry().lock()
            && let Some(rt) = guard.claims.get_mut(&key)
        {
            rt.current_email.clear();
            rt.running = false;
            rt.finished_at = now_ms();
        }
    });
    super::direct::json_response(
        StatusCode::OK,
        json!({ "ok": true, "running": true, "total": total }),
    )
}

pub fn captcha_status(state: &StandaloneState) -> Response {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mode = s
        .get("zai")
        .and_then(|z| z.get("captcha"))
        .and_then(|c| c.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("manual");
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ready": 0,
            "pending": 0,
            "minting": false,
            "mode": mode,
        }),
    )
}

/// Performs real Cloudflare delivery verification for `POST /admin/{zai,qwenwork}/mail/delivery`:
/// active zone, catch-all rule targeting the configured Worker, and Cloudflare MX hosts.
/// Persists the result onto `settings[scope].mail.domains[].delivery` so the UI badge updates.
pub async fn check_mail_delivery(
    state: &StandaloneState,
    scope: &str,
    val: &Value,
) -> (StatusCode, Value) {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let domain = val
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_start_matches('@')
        .to_ascii_lowercase();
    if domain.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "Domain is required." }),
        );
    }
    let (_, token, email, worker_name) =
        super::native_mail_worker::creds_from_body_or_settings(val, &settings, scope);
    if token.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "Save your Cloudflare credentials first." }),
        );
    }
    let ep = super::native_mail_worker::MailEndpoints::default();
    let mail_route = settings
        .get(scope)
        .and_then(|s| s.get("mailRouteId"))
        .and_then(|v| {
            v.as_str()
                .or_else(|| v.get("routeId").and_then(Value::as_str))
        });
    let Ok((_, exit)) =
        super::native_exit_resolver::resolve_exit(&settings, mail_route, &state.proxies, now_ms())
    else {
        return (
            StatusCode::BAD_GATEWAY,
            json!({ "ok": false, "error": "Configured mail route is unavailable." }),
        );
    };
    let client = &state.backend.client;
    let zones_res = super::native_mail_worker::cf_request(
        client,
        exit.clone(),
        &format!(
            "{}/zones?name={}&per_page=10",
            ep.cf_api,
            super::native_relay_deploy::pct_encode(&domain)
        ),
        "GET",
        super::native_mail_worker::cf_headers(&token, email.as_deref(), false),
        None,
        None,
        &token,
    )
    .await;
    let zone = match zones_res {
        Ok(doc) => doc
            .get("result")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|z| {
                    z.get("name")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                        == Some(domain.as_str())
                })
            })
            .cloned(),
        Err((st, msg)) => {
            return (
                StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY),
                json!({ "ok": false, "error": msg }),
            );
        }
    };
    let Some(zone) = zone else {
        return (
            StatusCode::NOT_FOUND,
            json!({ "ok": false, "error": format!("No Cloudflare zone found for {domain}.") }),
        );
    };
    let zone_id = zone.get("id").and_then(Value::as_str).unwrap_or("");
    let zone_ok = zone.get("status").and_then(Value::as_str) == Some("active");
    let catch_all_ok = super::native_mail_worker::cf_request(
        client,
        exit.clone(),
        &format!(
            "{}/zones/{zone_id}/email/routing/rules/catch_all",
            ep.cf_api
        ),
        "GET",
        super::native_mail_worker::cf_headers(&token, email.as_deref(), false),
        None,
        None,
        &token,
    )
    .await
    .ok()
    .is_some_and(|doc| {
        let r = doc.get("result").unwrap_or(&doc);
        let enabled = r.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let routed = r
            .get("actions")
            .and_then(Value::as_array)
            .is_some_and(|acts| {
                acts.len() == 1
                    && acts[0].get("type").and_then(Value::as_str) == Some("worker")
                    && acts[0]
                        .get("value")
                        .and_then(Value::as_array)
                        .is_some_and(|vals| {
                            vals.len() == 1 && vals[0].as_str() == Some(worker_name.as_str())
                        })
            });
        let match_all = r
            .get("matchers")
            .and_then(Value::as_array)
            .is_some_and(|ms| ms.len() == 1 && ms[0].get("type").and_then(Value::as_str) == Some("all"));
        enabled && routed && match_all
    });

    const CF_MX: &[&str] = &[
        "route1.mx.cloudflare.net",
        "route2.mx.cloudflare.net",
        "route3.mx.cloudflare.net",
    ];
    let hosts: Vec<String> = super::native_mail_worker::cf_request(
        client,
        exit,
        &format!(
            "{}/zones/{zone_id}/dns_records?type=MX&name={}",
            ep.cf_api,
            super::native_relay_deploy::pct_encode(&domain)
        ),
        "GET",
        super::native_mail_worker::cf_headers(&token, email.as_deref(), false),
        None,
        None,
        &token,
    )
    .await
    .ok()
    .and_then(|d| d.get("result").and_then(Value::as_array).cloned())
    .map(|arr| {
        arr.iter()
            .filter_map(|r| r.get("content").and_then(Value::as_str))
            .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
            .collect()
    })
    .unwrap_or_default();
    let missing: Vec<&str> = CF_MX
        .iter()
        .copied()
        .filter(|h| !hosts.iter().any(|x| x == h))
        .collect();
    let foreign: Vec<String> = hosts
        .iter()
        .filter(|h| !CF_MX.contains(&h.as_str()))
        .cloned()
        .collect();
    let mx_ok = missing.is_empty() && foreign.is_empty();
    let ok = zone_ok && catch_all_ok && mx_ok;
    let err_msg = if !zone_ok {
        format!("Zone {domain} is not active yet.")
    } else if !catch_all_ok {
        format!("Catch-all rule is not enabled and routed to worker {worker_name}.")
    } else if !missing.is_empty() {
        format!("Missing Cloudflare MX host(s): {}.", missing.join(", "))
    } else if !foreign.is_empty() {
        format!("Foreign MX record(s) present: {}.", foreign.join(", "))
    } else {
        String::new()
    };
    let delivery = json!({
        "ok": ok,
        "checkedAt": now_ms(),
        "zoneOk": zone_ok,
        "catchAllOk": catch_all_ok,
        "error": if err_msg.is_empty() { Value::Null } else { json!(err_msg) },
        "mx": {
            "ok": mx_ok,
            "hosts": hosts,
            "missing": missing,
            "foreign": foreign,
            "error": if mx_ok { Value::Null } else { json!(err_msg) },
        },
    });
    let mail_snapshot = settings
        .get(scope)
        .and_then(|s| s.get("mail"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(arr) = settings
        .get_mut(scope)
        .and_then(|s| s.get_mut("mail"))
        .and_then(|m| m.get_mut("domains"))
        .and_then(Value::as_array_mut)
        && let Some(obj) = arr
            .iter_mut()
            .find(|d| {
                d.get("domain")
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                    == Some(domain.as_str())
            })
            .and_then(Value::as_object_mut)
    {
        obj.insert("delivery".into(), delivery.clone());
        obj.insert("lastCheckedAt".into(), json!(now_ms()));
        if catch_all_ok {
            obj.insert("routingStatus".into(), json!("routed"));
        }
        let fp = super::native_mail_probe::delivery_fingerprint(
            &mail_snapshot,
            &Value::Object(obj.clone()),
        );
        obj.insert("deliveryFingerprint".into(), json!(fp));
        let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
    }
    (StatusCode::OK, delivery)
}

pub fn mail_delivery_get(state: &StandaloneState, scope: &str) -> Response {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mail = s.get(scope).and_then(|z| z.get("mail"));
    let domains = mail
        .and_then(|m| m.get("domains"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let configured = mail
        .and_then(|m| m.get("workerUrl").or_else(|| m.get("url")))
        .and_then(Value::as_str)
        .is_some_and(|u| !u.trim().is_empty())
        || domains.as_array().is_some_and(|a| !a.is_empty());
    super::direct::json_response(
        StatusCode::OK,
        json!({ "ok": true, "configured": configured, "domains": domains }),
    )
}

pub fn clear_workers_in_settings(state: &StandaloneState, kind: Option<&str>) {
    if let Some(mut s) = crate::storage::load_settings(&state.backend.state_dir) {
        if let Some(arr) = s
            .get_mut("zai")
            .and_then(|z| z.get_mut("workers"))
            .and_then(Value::as_array_mut)
        {
            if let Some(k) = kind {
                arr.retain(|w| w.get("kind").and_then(Value::as_str) != Some(k));
            } else {
                arr.clear();
            }
        }
        let _ = crate::storage::save_settings(&state.backend.state_dir, s);
    }
}
