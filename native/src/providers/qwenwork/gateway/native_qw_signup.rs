//! Native Rust QwenWork signup supervisor that reuses Z.ai's existing Python +
//! Playwright Chromium installation (`state/zai/genenv` + `state/zai/ms-playwright`)
//! and `resources/generator/qwenwork_signup.py` — zero duplicate browser install.
#![allow(dead_code)]
use super::native_qw_wb_accounts::public_qwen_signup_snapshot;
use super::native_qw_wb_live;
use super::native_server::StandaloneState;
use super::native_vpn_common::{hide_window, now_ms};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use uuid::Uuid;

struct QwenWorker {
    id: String,
    kind: String,
    state: String,
    message: String,
    email: String,
    exit_label: String,
    started_at: u64,
    finished_at: u64,
    uid: Option<String>,
    login_state: String,
    profile_dir: PathBuf,
    logs: Vec<String>,
    child: Option<Child>,
}

#[derive(Default)]
struct QwenSignupState {
    workers: HashMap<String, QwenWorker>,
    autogen_running: bool,
    autogen_paused: bool,
    autogen_status: String,
    autogen_reason: String,
    autogen_run_id: String,
    autogen_attempts: u64,
    autogen_completed: u64,
    autogen_succeeded: u64,
    autogen_failed: u64,
    autogen_consecutive_failures: u64,
    autogen_started_at: u64,
    autogen_finished_at: u64,
}

fn runtime() -> &'static Mutex<QwenSignupState> {
    static RT: OnceLock<Mutex<QwenSignupState>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(QwenSignupState::default()))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn err_json(status: StatusCode, msg: &str) -> Response {
    super::direct::json_response(status, json!({ "ok": false, "error": msg }))
}

fn is_terminal(state: &str) -> bool {
    matches!(state, "complete" | "failed" | "cancelled")
}

/// Locates `resources/generator/qwenwork_signup.py` reusing Z.ai's generator directory lookup.
pub fn find_qwen_signup_script(settings: &Value) -> Option<PathBuf> {
    if let Some(dir) = super::native_zai_generator::find_generator_dir(settings) {
        let p = dir.join("qwenwork_signup.py");
        if p.is_file() {
            return Some(p);
        }
    }
    let rel = Path::new("resources").join("generator").join("qwenwork_signup.py");
    if rel.is_file() {
        return Some(rel);
    }
    if cfg!(debug_assertions)
        && let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent()
    {
        let p = repo.join(&rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Reuses Z.ai's Python/Playwright executable (`zai.generator.pythonPath`, `state/zai/genenv`, or PATH).
pub fn find_python_for_playwright(state_dir: &Path, settings: &Value) -> Option<PathBuf> {
    if let Some(cfg_py) = settings
        .pointer("/zai/generator/pythonPath")
        .or_else(|| settings.pointer("/zai/pythonPath"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(cfg_py);
        if p.is_file() {
            return Some(p);
        }
    }
    let venv_py =
        super::native_zai_doctor::genenv_python_path(&super::native_zai_doctor::genenv_dir(state_dir));
    if venv_py.is_file() {
        return Some(venv_py);
    }
    None
}

/// True when both Z.ai's Python venv and `qwenwork_signup.py` are installed.
pub fn has_playwright_runner(state_dir: &Path, settings: &Value) -> bool {
    find_qwen_signup_script(settings).is_some()
        && find_python_for_playwright(state_dir, settings).is_some()
}

#[allow(clippy::too_many_arguments)]
pub fn build_signup_args(
    script: &Path,
    login_url: &str,
    email: &str,
    name: &str,
    password: &str,
    profile_dir: &Path,
    headless: bool,
    proxy: Option<&str>,
    mail_provider: &str,
    inbox_url: &str,
    inbox_secret: &str,
    tempmail_token: &str,
    tempmail_key: &str,
    timeout_sec: u64,
) -> Vec<String> {
    let mut args = vec![
        script.to_string_lossy().into_owned(),
        "--login-url".to_owned(),
        login_url.to_owned(),
        "--email".to_owned(),
        email.to_owned(),
        "--name".to_owned(),
        name.to_owned(),
        "--password".to_owned(),
        password.to_owned(),
        "--profile-dir".to_owned(),
        profile_dir.to_string_lossy().into_owned(),
        "--headless".to_owned(),
        if headless { "1" } else { "0" }.to_owned(),
        "--mail-provider".to_owned(),
        mail_provider.to_owned(),
        "--timeout-sec".to_owned(),
        timeout_sec.max(30).to_string(),
    ];
    if let Some(px) = proxy.filter(|s| !s.trim().is_empty()) {
        args.push("--proxy".to_owned());
        args.push(px.to_owned());
    }
    if !inbox_url.is_empty() {
        args.push("--inbox-url".to_owned());
        args.push(inbox_url.to_owned());
    }
    if !inbox_secret.is_empty() {
        args.push("--inbox-secret".to_owned());
        args.push(inbox_secret.to_owned());
    }
    if !tempmail_token.is_empty() {
        args.push("--tempmail-token".to_owned());
        args.push(tempmail_token.to_owned());
    }
    if !tempmail_key.is_empty() {
        args.push("--tempmail-key".to_owned());
        args.push(tempmail_key.to_owned());
    }
    args
}

fn push_log(rt: &mut QwenSignupState, id: &str, line: String) {
    if let Some(w) = rt.workers.get_mut(id) {
        w.message = line.clone();
        w.logs.push(line);
        if w.logs.len() > 60 {
            let drop_n = w.logs.len() - 60;
            w.logs.drain(0..drop_n);
        }
    }
}

fn finish_worker(id: &str, state_label: &str, msg: String, uid: Option<String>) {
    if let Ok(mut rt) = runtime().lock()
        && let Some(w) = rt.workers.get_mut(id)
        && !is_terminal(&w.state)
    {
        w.state = state_label.to_owned();
        w.message = msg.clone();
        w.finished_at = now_ms();
        if uid.is_some() {
            w.uid = uid;
        }
        w.logs.push(msg);
        if let Some(mut c) = w.child.take() {
            let _ = c.start_kill();
        }
        let _ = std::fs::remove_dir_all(&w.profile_dir);
    }
}

fn ready_regions_from_status(doc: &Value) -> Vec<String> {
    doc.get("regions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| r.get("state").and_then(Value::as_str) == Some("ready"))
                .filter_map(|r| r.get("region").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn snapshot(state: &StandaloneState, settings: &Value) -> Value {
    let mut snap = public_qwen_signup_snapshot(settings);
    let psi = ready_regions_from_status(&super::native_psiphon::status(settings));
    let sf = ready_regions_from_status(&super::native_surfshark::status(settings));
    let warp_ready = super::native_warp::pick_live_port(settings).is_some();
    let pool_count = state.proxies.ready_count(now_ms());

    let (workers, ag_snap) = runtime()
        .lock()
        .map(|rt| {
            let mut list: Vec<&QwenWorker> = rt.workers.values().collect();
            list.sort_by_key(|a| std::cmp::Reverse(a.started_at));
            let active = list.iter().filter(|w| !is_terminal(&w.state)).count();
            let rows: Vec<Value> = list
                .into_iter()
                .map(|w| {
                    json!({
                        "id": w.id,
                        "kind": w.kind,
                        "state": w.state,
                        "message": w.message,
                        "email": w.email,
                        "exit": w.exit_label,
                        "exitLabel": w.exit_label,
                        "startedAt": w.started_at,
                        "finishedAt": w.finished_at,
                        "uid": w.uid,
                        "logs": w.logs,
                    })
                })
                .collect();
            let status = if rt.autogen_status.is_empty() {
                if rt.autogen_running {
                    if rt.autogen_paused {
                        "paused"
                    } else {
                        "running"
                    }
                } else {
                    "idle"
                }
            } else {
                rt.autogen_status.as_str()
            };
            let ag = json!({
                "status": status,
                "reason": rt.autogen_reason,
                "runId": rt.autogen_run_id,
                "running": rt.autogen_running,
                "paused": rt.autogen_paused,
                "active": active,
                "counts": {
                    "attempts": rt.autogen_attempts,
                    "completedAttempts": rt.autogen_completed,
                    "succeeded": rt.autogen_succeeded,
                    "failed": rt.autogen_failed,
                    "consecutiveFailures": rt.autogen_consecutive_failures,
                },
                "startedAt": rt.autogen_started_at,
                "finishedAt": rt.autogen_finished_at,
            });
            (rows, ag)
        })
        .unwrap_or_default();

    if let Some(obj) = snap.as_object_mut() {
        obj.insert("job".into(), workers.first().cloned().unwrap_or(Value::Null));
        obj.insert("workers".into(), Value::Array(workers));
        obj.insert(
            "sharedBrowser".into(),
            json!(has_playwright_runner(&state.backend.state_dir, settings)),
        );
        if let Some(ex) = obj.get_mut("exitSummary").and_then(Value::as_object_mut) {
            ex.insert("psiphon".into(), json!(psi));
            ex.insert("surfshark".into(), json!(sf));
            ex.insert("poolCount".into(), json!(pool_count));
            ex.insert("warpReady".into(), json!(warp_ready));
        }
        if let Some(ag) = obj.get_mut("autogen").and_then(Value::as_object_mut)
            && let Some(src) = ag_snap.as_object()
        {
            for (k, v) in src {
                ag.insert(k.clone(), v.clone());
            }
        }
    }
    snap
}

fn resolve_signup_proxy(state: &StandaloneState, settings: &Value, val: &Value) -> (String, Option<String>) {
    if let Some(explicit) = val
        .get("proxy")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ("Proxy".to_owned(), Some(explicit.to_owned()));
    }
    let sources: Vec<String> = val
        .get("sources")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    for src in &sources {
        match src.as_str() {
            "psiphon" => {
                let rows = super::native_psiphon::regions_for(super::native_vpn_common::ExitScope::Other);
                if let Some((region, p, _)) = rows.first() {
                    return (
                        format!("psiphon · {region}"),
                        Some(format!("socks5://127.0.0.1:{p}")),
                    );
                }
            }
            "surfshark" => {
                let rows = super::native_surfshark::regions_for(super::native_vpn_common::ExitScope::Other);
                if let Some((region, p, _)) = rows.first() {
                    return (
                        format!("surfshark · {region}"),
                        Some(format!("socks5://127.0.0.1:{p}")),
                    );
                }
            }
            "warp" => {
                if let Some(p) = super::native_warp::pick_live_port(settings) {
                    return ("WARP".to_owned(), Some(format!("socks5://127.0.0.1:{p}")));
                }
            }
            "routes" => {
                if let Some(arr) = settings.get("routes").and_then(Value::as_array)
                    && let Some(r) = arr.iter().find(|r| {
                        r.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                            && r.get("kind").and_then(Value::as_str) != Some("direct")
                            && r.get("url").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
                    })
                    && let Some(u) = r.get("url").and_then(Value::as_str)
                {
                    let name = r.get("name").and_then(Value::as_str).unwrap_or("Route");
                    return (name.to_owned(), Some(u.to_owned()));
                }
            }
            "pool" => {
                if let Some(entry) = state.proxies.select_fastest(now_ms()) {
                    return ("Proxy pool".to_owned(), Some(entry.url));
                }
            }
            "pin" => {
                if let Some(p) = val
                    .get("pinnedProxy")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return ("Pinned proxy".to_owned(), Some(p.to_owned()));
                }
            }
            _ => {}
        }
    }
    ("Direct".to_owned(), None)
}

pub async fn handle_post(state: &StandaloneState, val: &Value) -> Response {
    let action = val.get("action").and_then(Value::as_str).unwrap_or("start");
    match action {
        "autogen-config" => {
            if let Some(cfg) = val.get("config").filter(|v| v.is_object()) {
                let cfg = cfg.clone();
                if crate::storage::update_settings(&state.backend.state_dir, |s| {
                    if let Some(root) = s.as_object_mut() {
                        let qw = root.entry("qwenwork").or_insert_with(|| json!({}));
                        if let Some(o) = qw.as_object_mut() {
                            o.insert("autogen".into(), cfg);
                        }
                    }
                    Ok::<_, ()>(())
                })
                .is_err()
                {
                    return err_json(StatusCode::INTERNAL_SERVER_ERROR, "save_failed");
                }
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "cancel" => {
            let target = val.get("id").and_then(Value::as_str).unwrap_or("");
            let ids: Vec<(String, String)> = runtime()
                .lock()
                .ok()
                .map(|rt| {
                    rt.workers
                        .values()
                        .filter(|w| !is_terminal(&w.state) && (target.is_empty() || w.id == target))
                        .map(|w| (w.id.clone(), w.login_state.clone()))
                        .collect()
                })
                .unwrap_or_default();
            for (id, ls) in ids {
                state.providers.qwenwork_login.cancel(&ls);
                finish_worker(&id, "cancelled", "Cancelled by user.".to_owned(), None);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "remove" => {
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            if let Ok(mut rt) = runtime().lock()
                && rt.workers.get(id).is_some_and(|w| is_terminal(&w.state))
            {
                rt.workers.remove(id);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "clear" => {
            if let Ok(mut rt) = runtime().lock() {
                rt.workers.retain(|_, w| !is_terminal(&w.state));
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "autogen-pause" => {
            if let Ok(mut rt) = runtime().lock() {
                rt.autogen_paused = true;
                if rt.autogen_running {
                    rt.autogen_status = "paused".to_owned();
                }
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "autogen-resume" => {
            if let Ok(mut rt) = runtime().lock() {
                rt.autogen_paused = false;
                if rt.autogen_running {
                    rt.autogen_status = "running".to_owned();
                }
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "autogen-stop" => {
            let ids: Vec<(String, String)> = runtime()
                .lock()
                .ok()
                .map(|mut rt| {
                    rt.autogen_running = false;
                    rt.autogen_paused = false;
                    rt.autogen_status = "stopped".to_owned();
                    rt.autogen_reason = "Stopped by user.".to_owned();
                    rt.autogen_finished_at = now_ms();
                    rt.workers
                        .values()
                        .filter(|w| !is_terminal(&w.state))
                        .map(|w| (w.id.clone(), w.login_state.clone()))
                        .collect()
                })
                .unwrap_or_default();
            for (id, ls) in ids {
                state.providers.qwenwork_login.cancel(&ls);
                finish_worker(&id, "cancelled", "Stopped.".to_owned(), None);
            }
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(snapshot(state, &s))
        }
        "autogen-start" => start_autogen(state, val).await,
        "start" => {
            let count = val.get("count").and_then(Value::as_u64).unwrap_or(1).clamp(1, 4);
            let mut last = None;
            for _ in 0..count {
                let r = start_worker(state, val, "manual").await;
                if !r.status().is_success() && last.is_none() {
                    return r;
                }
                last = Some(r);
            }
            last.unwrap_or_else(|| err_json(StatusCode::BAD_REQUEST, "No worker started."))
        }
        _ => err_json(StatusCode::BAD_REQUEST, "Unsupported signup action."),
    }
}

async fn start_autogen(state: &StandaloneState, val: &Value) -> Response {
    if let Some(cfg) = val.get("config").filter(|v| v.is_object()) {
        let cfg = cfg.clone();
        let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
            if let Some(root) = s.as_object_mut() {
                let qw = root.entry("qwenwork").or_insert_with(|| json!({}));
                if let Some(o) = qw.as_object_mut() {
                    o.insert("autogen".into(), cfg);
                }
            }
            Ok::<_, ()>(())
        });
    }
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if find_qwen_signup_script(&settings).is_none() {
        return err_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "QwenWork signup script (resources/generator/qwenwork_signup.py) is missing.",
        );
    }
    if find_python_for_playwright(&state.backend.state_dir, &settings).is_none() {
        return err_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "QwenWork signup reuses Z.ai's Python + Playwright Chromium environment (run Z.ai Doctor to install).",
        );
    }
    let snap_before = public_qwen_signup_snapshot(&settings);
    let ag_cfg = snap_before
        .pointer("/autogen/config")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let target = ag_cfg.get("target").and_then(Value::as_u64).unwrap_or(5).max(1);
    let attempt_limit = ag_cfg
        .get("attemptLimit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .max(1);
    let failure_limit = ag_cfg
        .get("failureLimit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .max(1);
    let cooldown_secs = ag_cfg
        .get("cooldownSeconds")
        .and_then(Value::as_u64)
        .unwrap_or(15);
    let run_id = format!("qa-{}", &Uuid::new_v4().simple().to_string()[..8]);
    if let Ok(mut rt) = runtime().lock() {
        rt.autogen_running = true;
        rt.autogen_paused = false;
        rt.autogen_status = "running".to_owned();
        rt.autogen_reason.clear();
        rt.autogen_run_id = run_id.clone();
        rt.autogen_attempts = 0;
        rt.autogen_completed = 0;
        rt.autogen_succeeded = 0;
        rt.autogen_failed = 0;
        rt.autogen_consecutive_failures = 0;
        rt.autogen_started_at = now_ms();
        rt.autogen_finished_at = 0;
    }

    let st_clone = state.clone();
    let base_val = ag_cfg;
    tokio::spawn(async move {
        loop {
            let (keep, paused, attempts, succeeded, consec_fail) = runtime()
                .lock()
                .map(|rt| {
                    (
                        rt.autogen_running && rt.autogen_run_id == run_id,
                        rt.autogen_paused,
                        rt.autogen_attempts,
                        rt.autogen_succeeded,
                        rt.autogen_consecutive_failures,
                    )
                })
                .unwrap_or((false, false, 0, 0, 0));
            if !keep {
                break;
            }
            if succeeded >= target {
                if let Ok(mut rt) = runtime().lock() {
                    rt.autogen_running = false;
                    rt.autogen_status = "completed".to_owned();
                    rt.autogen_reason = format!("Reached target ({succeeded}/{target}).");
                    rt.autogen_finished_at = now_ms();
                }
                break;
            }
            if attempts >= attempt_limit {
                if let Ok(mut rt) = runtime().lock() {
                    rt.autogen_running = false;
                    rt.autogen_status = "completed".to_owned();
                    rt.autogen_reason = format!("Reached attempt limit ({attempt_limit}).");
                    rt.autogen_finished_at = now_ms();
                }
                break;
            }
            if consec_fail >= failure_limit {
                if let Ok(mut rt) = runtime().lock() {
                    rt.autogen_running = false;
                    rt.autogen_status = "stopped".to_owned();
                    rt.autogen_reason = format!("Stopped after {failure_limit} consecutive failures.");
                    rt.autogen_finished_at = now_ms();
                }
                break;
            }
            if paused {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            if let Ok(mut rt) = runtime().lock() {
                rt.autogen_attempts += 1;
            }
            let resp = start_worker(&st_clone, &base_val, "autogen").await;
            let ok_spawn = resp.status().is_success();
            let wid_opt = if ok_spawn {
                axum::body::to_bytes(resp.into_body(), 128 * 1024)
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .and_then(|v| {
                        v.pointer("/job/id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
            } else {
                None
            };
            let mut attempt_ok = false;
            if let Some(wid) = wid_opt {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let (still_ag, w_state) = runtime()
                        .lock()
                        .ok()
                        .map(|rt| {
                            (
                                rt.autogen_running && rt.autogen_run_id == run_id,
                                rt.workers.get(&wid).map(|w| w.state.clone()),
                            )
                        })
                        .unwrap_or((false, None));
                    if !still_ag {
                        break;
                    }
                    match w_state.as_deref() {
                        Some("complete") => {
                            attempt_ok = true;
                            break;
                        }
                        Some("failed" | "cancelled") | None => break,
                        _ => {}
                    }
                }
            }
            if let Ok(mut rt) = runtime().lock()
                && rt.autogen_running
                && rt.autogen_run_id == run_id
            {
                rt.autogen_completed += 1;
                if attempt_ok {
                    rt.autogen_succeeded += 1;
                    rt.autogen_consecutive_failures = 0;
                } else {
                    rt.autogen_failed += 1;
                    rt.autogen_consecutive_failures += 1;
                }
            }
            if cooldown_secs > 0 {
                tokio::time::sleep(Duration::from_secs(cooldown_secs)).await;
            }
        }
    });

    ok_json(snapshot(state, &settings))
}

async fn start_worker(state: &StandaloneState, val: &Value, kind: &str) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let Some(script) = find_qwen_signup_script(&settings) else {
        return err_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "QwenWork signup script (resources/generator/qwenwork_signup.py) is missing.",
        );
    };
    let Some(python) = find_python_for_playwright(&state.backend.state_dir, &settings) else {
        return err_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "QwenWork signup reuses Z.ai's Python + Playwright Chromium environment (run Z.ai Doctor to install).",
        );
    };
    let snap_before = public_qwen_signup_snapshot(&settings);
    let mail_provider = val
        .get("mailProvider")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "cloudflare" | "temptf" | "tempmail_lol"))
        .or_else(|| snap_before.get("mailProvider").and_then(Value::as_str))
        .unwrap_or("cloudflare")
        .to_owned();
    let inbox_url = settings.pointer("/qwenwork/mail/inboxUrl").and_then(Value::as_str).unwrap_or("").to_owned();
    let inbox_secret = settings.pointer("/qwenwork/mail/inboxSecret").and_then(Value::as_str).unwrap_or("").to_owned();
    let (exit_label, proxy) = resolve_signup_proxy(state, &settings, val);
    let mail_exit = proxy
        .as_deref()
        .map(|u| super::compatible_exit::Exit::Proxy { url: u.to_owned() })
        .unwrap_or(super::compatible_exit::Exit::Direct {});
    let mut tempmail_token = String::new();
    let mut tempmail_key = String::new();
    let email = if let Some(explicit) = val.get("email").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        explicit.to_owned()
    } else if mail_provider == "temptf" {
        let cfg = settings.pointer("/qwenwork/mail/temptf").cloned().unwrap_or_else(|| json!({}));
        match super::native_temp_mail::temptf_allocate(&state.backend.client, &mail_exit, &cfg).await {
            Ok((em, _)) => em,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, &e),
        }
    } else if mail_provider == "tempmail_lol" {
        let cfg = settings.pointer("/qwenwork/mail/tempmailLol").cloned().unwrap_or_else(|| json!({}));
        match super::native_temp_mail::tempmail_lol_allocate(&state.backend.client, &mail_exit, &cfg).await {
            Ok((em, tok, key)) => {
                tempmail_token = tok;
                tempmail_key = key;
                em
            }
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, &e),
        }
    } else {
        val.get("domain").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            .or_else(|| snap_before.get("usableDomains").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str))
            .map(|d| format!("qw-{}@{d}", &Uuid::new_v4().simple().to_string()[..8]))
            .unwrap_or_default()
    };
    if mail_provider == "cloudflare" && (inbox_url.is_empty() || email.is_empty()) {
        return err_json(StatusCode::BAD_REQUEST, "Configure QwenWork Email setup (domain + Mail Worker) before starting signup.");
    }
    let Some(login_resp) = native_qw_wb_live::handle_async_action(state, "qwenwork", "login", &json!({})).await else {
        return err_json(StatusCode::BAD_GATEWAY, "Failed to initiate QwenWork login.");
    };
    let Ok(bytes) = axum::body::to_bytes(login_resp.into_body(), 64 * 1024).await else {
        return err_json(StatusCode::BAD_GATEWAY, "Invalid QwenWork login response.");
    };
    let login_doc: Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
    let login_url = login_doc.get("url").and_then(Value::as_str).unwrap_or("").to_owned();
    let login_state = login_doc.get("state").and_then(Value::as_str).unwrap_or("").to_owned();
    if login_url.is_empty() || login_state.is_empty() {
        return err_json(StatusCode::BAD_GATEWAY, login_doc.get("error").and_then(Value::as_str).unwrap_or("Failed to start QwenWork login."));
    }
    let id = format!("qw-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let profile_dir = state.backend.state_dir.join("qwenwork-profiles").join(&id);
    let headless = val.get("headless").and_then(Value::as_bool).unwrap_or(false);
    let timeout_sec = val.get("timeoutMinutes").and_then(Value::as_u64).unwrap_or(3).clamp(1, 30) * 60;
    let password = format!("Pg!{}", &Uuid::new_v4().simple().to_string()[..12]);
    let args = build_signup_args(
        &script, &login_url, &email, "PolyGate User", &password, &profile_dir, headless,
        proxy.as_deref(), &mail_provider, &inbox_url, &inbox_secret, &tempmail_token, &tempmail_key, timeout_sec,
    );
    let mut cmd = Command::new(&python);
    cmd.args(&args).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(pw_dir) = super::native_zai_doctor::playwright_browsers_dir(&state.backend.state_dir) {
        cmd.env("PLAYWRIGHT_BROWSERS_PATH", pw_dir);
    }
    hide_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            state.providers.qwenwork_login.cancel(&login_state);
            return err_json(StatusCode::BAD_GATEWAY, &format!("Could not start Z.ai Python Playwright runner: {e}"));
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    if let Ok(mut rt) = runtime().lock() {
        rt.workers.insert(id.clone(), QwenWorker {
            id: id.clone(), kind: kind.to_owned(), state: "starting".to_owned(),
            message: "Starting shared Z.ai Playwright Chromium…".to_owned(),
            email: email.clone(), exit_label, started_at: now_ms(), finished_at: 0, uid: None,
            login_state: login_state.clone(), profile_dir,
            logs: vec!["Starting shared Z.ai Playwright Chromium…".to_owned()], child: Some(child),
        });
    }
    if let Some(err_io) = stderr {
        let wid = id.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err_io).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() && let Ok(mut rt) = runtime().lock() {
                    push_log(&mut rt, &wid, format!("[stderr] {}", line.trim()));
                }
            }
        });
    }
    if let Some(out) = stdout {
        let wid = id.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(ev) = serde_json::from_str::<Value>(&line) {
                    match ev.get("event").and_then(Value::as_str) {
                        Some("log") => if let Some(msg) = ev.get("message").and_then(Value::as_str) && let Ok(mut rt) = runtime().lock() { push_log(&mut rt, &wid, msg.to_owned()); },
                        Some("state") => if let Some(st) = ev.get("state").and_then(Value::as_str) && let Ok(mut rt) = runtime().lock() && let Some(w) = rt.workers.get_mut(&wid) && !is_terminal(&w.state) { w.state = st.to_owned(); },
                        Some("error") => { finish_worker(&wid, "failed", ev.get("message").and_then(Value::as_str).unwrap_or("Signup browser error.").to_owned(), None); return; }
                        _ => {}
                    }
                }
            }
        });
    }
    let st_clone = state.clone();
    let wid = id;
    let ls = login_state;
    let max_polls = (timeout_sec / 2).max(15);
    tokio::spawn(async move {
        for _ in 0..max_polls {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let exited_early = runtime().lock().ok().and_then(|mut rt| {
                let w = rt.workers.get_mut(&wid)?;
                if is_terminal(&w.state) { return Some(None); }
                if let Some(ref mut ch) = w.child && let Ok(Some(status)) = ch.try_wait() {
                    return Some(Some(status.code().unwrap_or(1)));
                }
                None
            });
            if let Some(early) = exited_early {
                st_clone.providers.qwenwork_login.cancel(&ls);
                if let Some(code) = early {
                    finish_worker(&wid, "failed", format!("Signup runner exited early (code {code})."), None);
                }
                return;
            }
            if let Some(resp) = native_qw_wb_live::handle_async_action(&st_clone, "qwenwork", "poll", &json!({ "state": ls })).await
                && let Ok(b) = axum::body::to_bytes(resp.into_body(), 64 * 1024).await
                && let Ok(doc) = serde_json::from_slice::<Value>(&b)
                && doc.get("done").and_then(Value::as_bool) == Some(true)
            {
                let uid = doc.get("uid").and_then(Value::as_str).map(str::to_owned);
                finish_worker(&wid, "complete", "Account added to QwenWork pool.".to_owned(), uid);
                return;
            }
        }
        st_clone.providers.qwenwork_login.cancel(&ls);
        finish_worker(&wid, "failed", "Signup timed out.".to_owned(), None);
    });
    ok_json(snapshot(state, &settings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_shared_qwen_signup_script_and_builds_safe_args() {
        let script = find_qwen_signup_script(&json!({}));
        assert!(
            script.is_some(),
            "expected resources/generator/qwenwork_signup.py"
        );
        let args = build_signup_args(
            Path::new("qwenwork_signup.py"),
            "https://example.test/login",
            "user@example.test",
            "Test User",
            "pw",
            Path::new("profile"),
            true,
            Some("socks5://127.0.0.1:47100"),
            "cloudflare",
            "https://mail.example.test/inbox",
            "sec",
            "tm-tok",
            "tm-key",
            180,
        );
        assert!(args.contains(&"--headless".to_owned()));
        assert!(args.contains(&"socks5://127.0.0.1:47100".to_owned()));
        assert!(args.contains(&"--inbox-url".to_owned()));
        assert!(args.contains(&"--inbox-secret".to_owned()));
        assert!(args.contains(&"--tempmail-token".to_owned()));
        assert!(args.contains(&"--tempmail-key".to_owned()));
    }
}
