//! Handlers for `/admin/probe` and `/admin/probe/provider`, supporting single-model
//! probes, catalog sync (when `baseUrl` is provided), batch provider probes, and stop flags.
use super::model_registry::ModelRecord;
use super::native_server::StandaloneState;
use axum::response::Response;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

fn ok_json(v: Value) -> Response {
    super::direct::json_response(axum::http::StatusCode::OK, v)
}

fn stop_flags() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static FLAGS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    FLAGS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_stop_flag(provider_id: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut g) = stop_flags().lock() {
        g.insert(provider_id.to_owned(), flag.clone());
    }
    flag
}

fn trigger_stop(provider_id: &str) -> bool {
    if let Ok(g) = stop_flags().lock()
        && let Some(flag) = g.get(provider_id)
    {
        flag.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

fn clear_stop_flag(provider_id: &str) {
    if let Ok(mut g) = stop_flags().lock() {
        g.remove(provider_id);
    }
}

async fn probe_single_model(
    state: &StandaloneState,
    model: &ModelRecord,
    settings: &Value,
    stop: Option<&AtomicBool>,
) -> Value {
    // Share gateway capacity without charging any client's budget or model health.
    let probe = super::native_keys::ClientKey::read(&json!({"id":"internal-probe"}));
    let _permit = match state.keys.admit(&probe, settings, std::time::Duration::from_secs(30)).await {
        Ok(permit) => permit,
        Err(e) => return json!({"id":model.id,"ok":false,"queueError":true,
            "status":e.status.as_u16(),"summary":e.message}),
    };
    // A queued check may outlive its route, catalog revision or batch.
    let fresh = crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
    let current = state.models.get(&model.id);
    if stop.is_some_and(|flag| flag.load(Ordering::SeqCst))
        || current.as_ref().is_none_or(|current| current.revision != model.revision)
    {
        return json!({"id":model.id,"ok":false,"skipped":true,"summary":"Check cancelled or model changed"});
    }
    let now = super::native_keys::now_ms();
    if current.is_some_and(|current| {
        current.cooldown_until > now as f64 && current.cooldown_until > model.cooldown_until
    }) {
        return json!({"id":model.id,"ok":false,"skipped":true,"summary":"Model entered cooldown while waiting"});
    }
    let settings = &fresh;
    let prov_cfg = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(model.provider_id.as_str()))
        });
    let Some(provider) = prov_cfg.filter(|p| p["enabled"] == true && settings["enabled"] != false)
    else {
        return json!({"ok":false,"summary":"Provider or gateway disabled"});
    };
    let kind = provider["kind"].as_str().unwrap_or(&model.provider_id);
    let exit = match super::native_route_plan::provider_exit(
        settings,
        provider,
        kind,
        &state.proxies,
        now,
    ) {
        Ok((_, exit)) => exit,
        Err(e) => {
            return json!({"id":model.id,"ok":false,"status":503,"routeError":true,"summary":e});
        }
    };
    let start = std::time::Instant::now();
    let (status, chat, note) =
        super::native_route_test::probe_model(state, exit, model, provider, now).await;
    let ms = start.elapsed().as_millis() as u64;
    let ok = chat == "ok";
    state.models.record_current_probe(
        model,
        status,
        ms,
        ok,
        (!ok).then(|| note.to_owned()),
        now,
    );
    json!({"id":model.id,"ok":ok,"modelLimited":chat=="model-limit","status":status,"state":if ok{"available"}else if matches!(status,404|410){"unavailable"}else{"unchecked"},"latencyMs":ms,"summary":format!("{} {note} (HTTP {status})",model.id)})
}

static PROGRESS: std::sync::LazyLock<Mutex<HashMap<String, Value>>> =
    std::sync::LazyLock::new(Default::default);
pub fn progress() -> Value {
    let now = super::native_keys::now_ms();
    let mut runs = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    runs.retain(|_, r| {
        r["running"] == true
            || now.saturating_sub(r["finishedAt"].as_u64().unwrap_or_default()) < 600_000
    });
    json!(*runs)
}

fn pause_provider(result: &Value) -> bool {
    result["routeError"] == true || (result["status"] == 429 && result["modelLimited"] != true)
}

fn due(
    p: &Value,
    settings: &Value,
    models: Vec<ModelRecord>,
    now: u64,
    attempted: &HashMap<String, u64>,
) -> Option<ModelRecord> {
    if settings["enabled"] == false || p["enabled"] == false {
        return None;
    }
    let minutes = p["autoCheckMinutes"].as_u64().unwrap_or_else(|| {
        if settings["autoProbe"] == true && p["kind"] != "kilo" {
            settings["refreshMinutes"].as_u64().unwrap_or(60)
        } else {
            0
        }
    });
    if minutes == 0 {
        return None;
    }
    let cutoff = now.saturating_sub(minutes.saturating_mul(60000));
    models
        .into_iter()
        .filter(|m| {
            p["id"] == m.provider_id
                && m.cooldown_until <= now as f64
                && m.checked_at.max(*attempted.get(&m.id).unwrap_or(&0)) < cutoff
        })
        .min_by_key(|m| m.checked_at)
}

#[derive(Default)]
struct Schedule {
    attempted: HashMap<String, u64>,
    backoff: HashMap<String, u64>,
}
impl Schedule {
    async fn tick(&mut self, state: &StandaloneState, settings: &Value, clock: impl Fn() -> u64) {
        if settings["enabled"] != true {
            return;
        }
        for p in settings["providers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["enabled"] == true)
        {
            let Some(id) = p["id"].as_str() else { continue };

            let now = clock();
            if progress()[id]["running"] == true || self.backoff.get(id).is_some_and(|t| *t > now) {
                continue;
            }
            if let Some(model) = due(p, settings, state.models.all(), now, &self.attempted) {
                let fresh =
                    crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
                if fresh["enabled"] != true {
                    break;
                }
                let Some(current) = fresh["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|cfg| cfg["id"] == id && cfg["enabled"] == true)
                else {
                    continue;
                };
                if current != p || progress()[id]["running"] == true {
                    continue;
                }
                self.attempted.insert(model.id.clone(), now);
                let result = probe_single_model(state, &model, &fresh, None).await;
                if result["queueError"] == true || result["skipped"] == true {
                    self.attempted.remove(&model.id);
                    continue;
                }
                if pause_provider(&result) {
                    self.backoff
                        .insert(id.into(), clock().saturating_add(900_000));
                }
            }
        }
    }
}

pub async fn schedule(state: StandaloneState) {
    let mut scored_at = 0;
    let mut schedule = Schedule::default();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        let Some(settings) = crate::storage::load_settings(&state.backend.state_dir) else {
            continue;
        };
        if settings["enabled"] != true {
            continue;
        }
        let timestamp = super::native_keys::now_ms();
        if timestamp.saturating_sub(scored_at) >= 60_000
            && let Ok(penalties) = super::native_metrics_db::penalties(
                &state.backend.state_dir.join("activity.sqlite"),
                timestamp,
            )
            .await
        {
            state.models.apply_penalties(&penalties);
            scored_at = timestamp;
        }
        schedule
            .tick(&state, &settings, super::native_keys::now_ms)
            .await;
    }
}

pub async fn handle(state: &StandaloneState, path: &str, val: &Value) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));

    if path == "/admin/probe"
        && let Some(model_id) = val.get("id").and_then(Value::as_str)
        && let Some(model) = state.models.get(model_id)
    {
        return ok_json(probe_single_model(state, &model, &settings, None).await);
    }

    let provider_id = val
        .get("providerId")
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if provider_id.is_empty() {
        return ok_json(json!({ "ok": false, "error": "missing_provider_or_url" }));
    }

    if val.get("stop").and_then(Value::as_bool) == Some(true) {
        let _ = trigger_stop(provider_id);
        return ok_json(json!({ "ok": true, "stopped": true, "providerId": provider_id }));
    }

    let base_url = val.get("baseUrl").and_then(Value::as_str).unwrap_or("");
    let api_key = val.get("apiKey").and_then(Value::as_str);
    if !base_url.is_empty() {
        let route_id = val.get("routeId").and_then(Value::as_str).or_else(|| {
            settings
                .get("providers")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some(provider_id))
                        .and_then(|p| p.get("routeId").and_then(Value::as_str))
                })
        });
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let exit = match super::native_exit_resolver::resolve_scoped_exit(
            &settings,
            route_id,
            &state.proxies,
            now,
            super::native_exit_resolver::catalog_scope(&settings, provider_id),
        ) {
            Ok((_, e)) => e,
            Err(e) => return ok_json(json!({ "ok": false, "error": e })),
        };
        let res = if provider_id == "kilo" {
            super::native_catalog_sync::sync_kilo_models_via_exit(
                &state.backend.client,
                &exit,
                &state.models,
                base_url,
                api_key,
                &super::native_catalog_sync::kilo_selection(&settings),
            )
            .await
        } else {
            super::native_catalog_sync::sync_openai_compat_models_via_exit(
                &state.backend.client,
                &exit,
                &state.models,
                provider_id,
                base_url,
                api_key,
                None,
                None,
            )
            .await
        };
        return match res {
            Ok(n) => ok_json(json!({ "ok": true, "models": n })),
            Err(e) => ok_json(json!({ "ok": false, "error": e })),
        };
    }

    // Batch probe all models registered for this provider.
    if let Some(model) = state.models.get(provider_id) {
        return ok_json(probe_single_model(state, &model, &settings, None).await);
    }
    let provider = settings["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == provider_id);
    let Some(provider) = provider else {
        return super::direct::json_response(
            axum::http::StatusCode::NOT_FOUND,
            json!({"error":"Unknown provider"}),
        );
    };
    if provider["enabled"] != true || settings["enabled"] == false {
        return super::direct::json_response(
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error":"Provider or gateway switched off"}),
        );
    }
    let models: Vec<ModelRecord> = state
        .models
        .all()
        .into_iter()
        .filter(|m| m.provider_id == provider_id)
        .collect();
    let models: Vec<_> = models
        .into_iter()
        .filter(|m| m.cooldown_until <= super::native_keys::now_ms() as f64)
        .collect();
    if models.is_empty() {
        return super::direct::json_response(
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error":"No models ready for checking"}),
        );
    }
    let id = provider_id.to_owned();
    let mut run = json!({"providerId":id,"startedAt":super::native_keys::now_ms(),"running":true,"total":models.len(),"done":0,"ok":0,"failed":0,"limited":0});
    let flag = {
        let mut runs = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = runs.get(&id)
            && r["running"] == true
        {
            return ok_json(r.clone());
        }
        runs.insert(id.clone(), run.clone());
        register_stop_flag(&id)
    };
    let reply = run.clone();
    let state = state.clone();
    tokio::spawn(async move {
        for (i, m) in models.iter().enumerate() {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            if flag.load(Ordering::SeqCst)
                || settings["enabled"] == false
                || !settings["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["id"] == id && p["enabled"] == true)
            {
                run["note"] = json!(format!("Stopped after {i} of {}", models.len()));
                break;
            }
            let result = probe_single_model(&state, m, &settings, Some(&flag)).await;
            if result["queueError"] == true || result["skipped"] == true {
                run["note"] = result["summary"].clone();
                break;
            }
            let field = if result["ok"] == true { "ok" } else { "failed" };
            run[field] = json!(run[field].as_u64().unwrap_or(0) + 1);
            if result["modelLimited"] == true {
                run["limited"] = json!(run["limited"].as_u64().unwrap_or(0) + 1);
            }
            run["done"] = json!(i + 1);
            PROGRESS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone(), run.clone());
            if pause_provider(&result) {
                run["note"] = if result["routeError"] == true {
                    result["summary"].clone()
                } else {
                    json!("The provider asked to slow down.")
                };
                break;
            }
        }
        let limited = run["limited"].as_u64().unwrap_or_default();
        if limited > 0 {
            let prefix = run["note"].as_str().unwrap_or("");
            let count = if limited == 1 {
                "1 model has no allowance of its own left for now".to_owned()
            } else {
                format!("{limited} models have no allowance of their own left for now")
            };
            let tail = if prefix.is_empty() && limited < models.len() as u64 {
                "; the other models were still checked."
            } else {
                "."
            };
            run["note"] = json!(format!("{prefix} {count}{tail}").trim());
        }
        run["running"] = json!(false);
        run["finishedAt"] = json!(super::native_keys::now_ms());
        clear_stop_flag(&id);
        PROGRESS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, run);
    });
    ok_json(reply)
}
#[test]
fn scheduled_check_skips_recent_and_disabled() {
    let m = ModelRecord {
        provider_id: "p".into(),
        id: "p/m".into(),
        ..Default::default()
    };
    let p = json!({"id":"p","autoCheckMinutes":60});
    let now = 7_200_000;
    let attempted = HashMap::new();
    assert!(due(&p, &json!({}), vec![m.clone()], now, &attempted).is_some());
    assert!(
        due(
            &json!({"id":"p","autoCheckMinutes":0}),
            &json!({"autoProbe":true}),
            vec![m.clone()],
            now,
            &attempted
        )
        .is_none()
    );
    assert!(
        due(
            &p,
            &json!({}),
            vec![m],
            now,
            &HashMap::from([("p/m".into(), now)])
        )
        .is_none()
    );
}

#[cfg(test)]
#[path = "probe_batch_tests.rs"]
mod batch_tests;
