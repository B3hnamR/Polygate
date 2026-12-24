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

async fn probe_single_model(state: &StandaloneState, model: &ModelRecord, settings: &Value) -> Value {
    let prov_cfg = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(model.provider_id.as_str()))
        });
    let prov_kind = prov_cfg
        .and_then(|p| p.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or(model.provider_id.as_str());
    let prov_base = prov_cfg
        .and_then(|p| p.get("baseUrl"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let prov_key = prov_cfg
        .and_then(|p| p.get("apiKey"))
        .and_then(Value::as_str);
    let prov_route = prov_cfg
        .and_then(|p| p.get("routeId"))
        .and_then(Value::as_str);
    let probe_body = json!({
        "model": model.upstream_id,
        "messages": [{ "role": "user", "content": "ping" }],
        "max_tokens": 8,
        "stream": false,
    });
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let exit = match super::native_exit_resolver::resolve_exit(
        settings,
        prov_route,
        &state.proxies,
        now,
    ) {
        Ok((_, e)) => e,
        Err(e) => {
            return json!({
                "id": model.id,
                "ok": false,
                "state": "unchecked",
                "latencyMs": 0,
                "summary": e,
            });
        }
    };
    let started = std::time::Instant::now();
    let clip = |st: u16, text: String| {
        (
            st,
            if st >= 400 {
                super::native_route_test::extract_error_detail(&text)
            } else {
                String::new()
            },
        )
    };
    let res: Result<(u16, String), String> = match prov_kind {
        "free" => match state
            .providers
            .opencode
            .send_chat(
                exit,
                "cli",
                "polygate",
                std::collections::BTreeMap::new(),
                probe_body,
                now,
            )
            .await
        {
            Ok((resp, _, _)) => {
                let st = resp.status().as_u16();
                let detail = if st >= 400 {
                    let b = axum::body::to_bytes(resp.into_body(), 8 * 1024)
                        .await
                        .unwrap_or_default();
                    super::native_route_test::extract_error_detail(&String::from_utf8_lossy(&b))
                } else {
                    String::new()
                };
                Ok((st, detail))
            }
            Err(s) => Err(format!("HTTP {s}")),
        },
        "opencode" if prov_base.is_empty() => match state
            .providers
            .opencode
            .send_chat(
                exit,
                "cli",
                "polygate",
                std::collections::BTreeMap::new(),
                probe_body,
                now,
            )
            .await
        {
            Ok((resp, _, _)) => {
                let st = resp.status().as_u16();
                let detail = if st >= 400 {
                    let b = axum::body::to_bytes(resp.into_body(), 8 * 1024)
                        .await
                        .unwrap_or_default();
                    super::native_route_test::extract_error_detail(&String::from_utf8_lossy(&b))
                } else {
                    String::new()
                };
                Ok((st, detail))
            }
            Err(s) => Err(format!("HTTP {s}")),
        },
        "kilo" => {
            let base = if prov_base.is_empty() {
                super::kilo_service::KILO_BASE
            } else {
                prov_base
            };
            super::kilo_service::send_chat_via_exit(
                &state.backend.client,
                &exit,
                base,
                prov_key,
                &model.upstream_id,
                &probe_body,
            )
            .await
            .map(|(st, t, _)| clip(st, t))
        }
        "openai" | "opencode" if !prov_base.is_empty() => {
            let url = format!("{}/chat/completions", prov_base.trim_end_matches('/'));
            match super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::POST,
                &url,
            ) {
                Ok(req_builder) => {
                    let mut req = req_builder.json(&probe_body);
                    if let Some(k) = prov_key.filter(|s| !s.is_empty()) {
                        req = req.bearer_auth(k);
                    }
                    match req.send().await {
                        Ok(r) => {
                            let st = r.status().as_u16();
                            let raw = if st >= 400 {
                                r.text().await.unwrap_or_default()
                            } else {
                                String::new()
                            };
                            Ok(clip(st, raw))
                        }
                        Err(e) => Err(e.to_string()),
                    }
                }
                Err(e) => Err(e),
            }
        }
        "zai" => state
            .providers
            .zai
            .send_chat_via_exit(&exit, None, &model.upstream_id, &probe_body, now)
            .await
            .map(|(st, t, _)| clip(st, t)),
        "deepai" => state
            .providers
            .deepai
            .send_chat_via_exit(&exit, None, &model.upstream_id, None, &probe_body, now)
            .await
            .map(|(st, t, _)| clip(st, t)),
        "qwenwork" => state
            .providers
            .qwenwork
            .send_chat_via_exit(&exit, None, &model.upstream_id, &probe_body, now)
            .await
            .map(|(st, t, _)| clip(st, t)),
        "workbuddy" => state
            .providers
            .workbuddy
            .send_chat_via_exit(&exit, None, &model.upstream_id, &probe_body, now)
            .await
            .map(|(st, t, _)| clip(st, t)),
        "freebuff" => state
            .providers
            .freebuff
            .send_bearer_chat_via_exit(&exit, None, &model.upstream_id, &probe_body, now)
            .await
            .map(|(st, t, _)| clip(st, t)),
        _ => Err("Unsupported native probe provider".to_owned()),
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    match res {
        Ok((status, _)) if status < 400 => {
            state
                .models
                .record_probe(&model.id, status, latency_ms, true, None, now);
            json!({
                "id": model.id,
                "ok": true,
                "state": "available",
                "latencyMs": latency_ms,
                "summary": format!("{} answered in {latency_ms} ms", model.id),
            })
        }
        Ok((status, detail)) => {
            let err = if detail.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {detail}")
            };
            state
                .models
                .record_probe(&model.id, status, latency_ms, false, Some(err.clone()), now);
            json!({
                "id": model.id,
                "ok": false,
                "state": if matches!(status, 404 | 410) { "unavailable" } else { "unchecked" },
                "latencyMs": latency_ms,
                "summary": format!("{} returned {err}", model.id),
            })
        }
        Err(e) => {
            state
                .models
                .record_probe(&model.id, 0, latency_ms, false, Some(e.clone()), now);
            json!({
                "id": model.id,
                "ok": false,
                "state": "unchecked",
                "latencyMs": latency_ms,
                "summary": e,
            })
        }
    }
}

pub async fn handle(state: &StandaloneState, path: &str, val: &Value) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));

    if path == "/admin/probe"
        && let Some(model_id) = val.get("id").and_then(Value::as_str)
        && let Some(model) = state.models.get(model_id)
    {
        return ok_json(probe_single_model(state, &model, &settings).await);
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
        let exit = match super::native_exit_resolver::resolve_exit(
            &settings,
            route_id,
            &state.proxies,
            now,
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
        return ok_json(probe_single_model(state, &model, &settings).await);
    }
    let models: Vec<ModelRecord> = state
        .models
        .all()
        .into_iter()
        .filter(|m| m.provider_id == provider_id)
        .collect();
    let flag = register_stop_flag(provider_id);
    let mut results = Vec::new();
    let mut ok_count = 0usize;
    let mut failed_count = 0usize;
    let mut stopped = false;
    for model in &models {
        if flag.load(Ordering::SeqCst) {
            stopped = true;
            break;
        }
        let r = probe_single_model(state, model, &settings).await;
        if r.get("ok").and_then(Value::as_bool) == Some(true) {
            ok_count += 1;
        } else {
            failed_count += 1;
        }
        results.push(r);
    }
    clear_stop_flag(provider_id);
    ok_json(json!({
        "ok": true,
        "providerId": provider_id,
        "checked": results.len(),
        "okCount": ok_count,
        "failedCount": failed_count,
        "stopped": stopped,
        "results": results,
    }))
}
