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

pub fn handle_autogen_action(state: &StandaloneState, action: &str, settings: &Value) -> Response {
    let key = state.backend.state_dir.clone();
    let mut snap = super::native_zai_import::public_autogen_snapshot(settings);
    let mut guard = match registry().lock() {
        Ok(g) => g,
        Err(_) => {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "batch_state_poisoned" }),
            );
        }
    };
    let rt = guard.autogen.entry(key).or_insert_with(|| AutogenRuntime {
        status: "idle".into(),
        ..Default::default()
    });
    match action {
        "start" => {
            let script = std::env::current_dir()
                .ok()
                .map(|d| d.join("resources/generator/main.py"))
                .filter(|p| p.is_file());
            if script.is_none() {
                rt.status = "failed".into();
                rt.reason = "resources/generator/main.py not found.".into();
                rt.finished_at = now_ms();
                push_event(rt, "error", rt.reason.clone());
            } else {
                rt.status = "running".into();
                rt.reason.clear();
                rt.started_at = now_ms();
                rt.finished_at = 0;
                push_event(rt, "info", "Auto Generate started.".into());
            }
        }
        "pause" => {
            if rt.status == "running" {
                rt.status = "paused".into();
                push_event(rt, "info", "Auto Generate paused.".into());
            }
        }
        "resume" => {
            if rt.status == "paused" {
                rt.status = "running".into();
                push_event(rt, "info", "Auto Generate resumed.".into());
            }
        }
        "stop" => {
            let _ = state.zai_generator.stop(None);
            rt.status = "stopped".into();
            rt.finished_at = now_ms();
            push_event(rt, "info", "Auto Generate stopped.".into());
        }
        "reset" => {
            let _ = state.zai_generator.stop(None);
            *rt = AutogenRuntime {
                status: "idle".into(),
                ..Default::default()
            };
        }
        _ => {}
    }
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("status".into(), json!(rt.status));
        obj.insert("reason".into(), json!(rt.reason));
        obj.insert("startedAt".into(), json!(rt.started_at));
        obj.insert("finishedAt".into(), json!(rt.finished_at));
        obj.insert("events".into(), json!(rt.events));
    }
    super::direct::json_response(StatusCode::OK, snap)
}

pub fn claims_status_overlay(state: &StandaloneState, mut base: Value) -> Value {
    if let Ok(guard) = registry().lock()
        && let Some(rt) = guard.claims.get(&state.backend.state_dir)
        && let Some(batch) = base.get_mut("batch").and_then(Value::as_object_mut)
    {
        batch.insert("running".into(), json!(rt.running));
        batch.insert("startedAt".into(), json!(rt.started_at));
        batch.insert("finishedAt".into(), json!(rt.finished_at));
        batch.insert("total".into(), json!(rt.total));
        batch.insert("done".into(), json!(rt.done));
        batch.insert("results".into(), json!(rt.results));
    }
    base
}

pub async fn handle_claims_action(state: &StandaloneState, action: &str) -> Response {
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
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let ids: Vec<String> = settings
        .get("zai")
        .and_then(|z| z.get("accounts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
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
            let resp =
                super::native_zai_import::claim_account(&st, &json!({ "id": id, "dryRun": true }))
                    .await;
            let ok = resp.status().is_success();
            if let Ok(mut guard) = registry().lock()
                && let Some(rt) = guard.claims.get_mut(&key)
            {
                rt.done += 1;
                rt.results.push(json!({
                    "id": id,
                    "ok": ok,
                    "status": resp.status().as_u16(),
                    "at": now_ms(),
                }));
            }
        }
        if let Ok(mut guard) = registry().lock()
            && let Some(rt) = guard.claims.get_mut(&key)
        {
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
