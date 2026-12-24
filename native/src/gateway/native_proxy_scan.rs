//! Background proxy-source fetcher and bounded-concurrency pool scanner.
//! Backs `POST /admin/proxies/scan`, `POST /admin/pool/find`, `POST /admin/proxies/stop`,
//! and the live `job`/`list` progress objects returned by `GET /admin/pool`.
use super::native_server::StandaloneState;
use super::proxy_pool;
use super::proxy_sources::PROXY_SOURCES;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Default, Clone)]
struct JobProgress {
    running: bool,
    phase: String,
    total: usize,
    done: usize,
    ready: usize,
    failed: usize,
    message: String,
    finished_at: u64,
    deep: bool,
}

#[derive(Default, Clone)]
struct ListProgress {
    running: bool,
    kind: String,
    phase: String,
    total: usize,
    done: usize,
    passed: usize,
    message: String,
    finished_at: u64,
}

#[derive(Default)]
struct ScanState {
    job: JobProgress,
    list: ListProgress,
}

fn scan_state() -> &'static Mutex<ScanState> {
    static ST: OnceLock<Mutex<ScanState>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(ScanState::default()))
}

fn cancel_flag() -> &'static AtomicBool {
    static FLAG: OnceLock<AtomicBool> = OnceLock::new();
    FLAG.get_or_init(|| AtomicBool::new(false))
}

pub fn job_snapshot(live_ready: usize) -> Value {
    let g = scan_state().lock().ok();
    let j = g.map(|s| s.job.clone()).unwrap_or_default();
    json!({
        "running": j.running,
        "phase": j.phase,
        "total": j.total,
        "done": j.done,
        "ready": if j.running { j.ready } else { live_ready },
        "failed": j.failed,
        "message": j.message,
        "finishedAt": j.finished_at,
        "deep": j.deep,
    })
}

pub fn list_snapshot() -> Value {
    let g = scan_state().lock().ok();
    let l = g.map(|s| s.list.clone()).unwrap_or_default();
    json!({
        "running": l.running,
        "kind": l.kind,
        "phase": l.phase,
        "total": l.total,
        "done": l.done,
        "passed": l.passed,
        "message": l.message,
        "finishedAt": l.finished_at,
    })
}

pub fn stop_scan() -> Value {
    cancel_flag().store(true, Ordering::SeqCst);
    if let Ok(mut s) = scan_state().lock() {
        if s.job.running {
            s.job.running = false;
            s.job.phase = "stopped".to_owned();
            s.job.message = "Scan stopped".to_owned();
            s.job.finished_at = now_ms();
        }
        if s.list.running {
            s.list.running = false;
            s.list.phase = "stopped".to_owned();
            s.list.message = "Source fetch stopped".to_owned();
            s.list.finished_at = now_ms();
        }
    }
    json!({ "ok": true, "running": false })
}

fn normalize_line(raw: &str, hint: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    if t.contains("://") {
        return proxy_pool::validate_proxy_url(t).ok().map(|()| t.to_owned());
    }
    let proto = if hint == "all" { "http" } else { hint };
    let cand = format!("{proto}://{t}");
    proxy_pool::validate_proxy_url(&cand).ok().map(|()| cand)
}

fn collect_sources(settings: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let use_builtin = settings
        .pointer("/proxyLists/builtin")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if let Some(arr) = settings
        .pointer("/proxyLists/sources")
        .or_else(|| settings.get("proxySources"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let url = item.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if enabled && (url.starts_with("http://") || url.starts_with("https://")) {
                let proto = item
                    .get("proto")
                    .or_else(|| item.get("protocol"))
                    .and_then(Value::as_str)
                    .unwrap_or("all")
                    .to_ascii_lowercase();
                out.push((proto, url.to_owned()));
            }
        }
    }
    if use_builtin {
        for &(proto, url) in PROXY_SOURCES {
            out.push((proto.to_owned(), url.to_owned()));
        }
    }
    out
}

/// Starts a background scan (`"scan"`) or source fetch + test (`"find"`).
/// Returns immediately with the current counts so the UI can poll `GET /admin/pool`.
pub fn start_scan(state: &StandaloneState, kind: &'static str) -> Value {
    let already_running = scan_state()
        .lock()
        .ok()
        .is_some_and(|s| s.job.running || s.list.running);
    let now = now_ms();
    if already_running {
        return json!({
            "ok": true,
            "running": true,
            "ready": state.proxies.ready_count(now),
            "total": state.proxies.total_count(),
        });
    }
    cancel_flag().store(false, Ordering::SeqCst);
    if let Ok(mut s) = scan_state().lock() {
        s.job = JobProgress {
            running: true,
            phase: if kind == "find" { "fetching" } else { "testing" }.to_owned(),
            message: if kind == "find" {
                "Fetching proxy sources…"
            } else {
                "Testing proxy pool…"
            }
            .to_owned(),
            ..Default::default()
        };
        if kind == "find" {
            s.list = ListProgress {
                running: true,
                kind: "sources".to_owned(),
                phase: "fetching".to_owned(),
                message: "Fetching proxy lists…".to_owned(),
                ..Default::default()
            };
        }
    }
    let st = state.clone();
    tokio::spawn(async move {
        run_scan(st, kind).await;
    });
    json!({
        "ok": true,
        "running": true,
        "ready": state.proxies.ready_count(now),
        "total": state.proxies.total_count(),
    })
}

async fn run_scan(state: StandaloneState, kind: &'static str) {
    let cancel = cancel_flag();
    if kind == "find" {
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let sources = collect_sources(&settings);
        if let Ok(mut s) = scan_state().lock() {
            s.list.total = sources.len();
        }
        let mut seen: HashSet<String> = state.proxies.list().into_iter().map(|p| p.url).collect();
        let mut added = 0usize;
        for (idx, (proto, url)) in sources.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(resp) = state
                .backend
                .client
                .get(url)
                .timeout(Duration::from_secs(8))
                .send()
                .await
                && resp.status().is_success()
                && let Ok(text) = resp.text().await
            {
                let clipped = if text.len() > 2 * 1024 * 1024 {
                    &text[..text.floor_char_boundary(2 * 1024 * 1024)]
                } else {
                    &text
                };
                for line in clipped.lines().take(500) {
                    if let Some(cand) = normalize_line(line, proto)
                        && seen.insert(cand.clone())
                        && state
                            .proxies
                            .add(format!("px-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]), &cand)
                            .is_ok()
                    {
                        added += 1;
                    }
                    if added >= 1000 {
                        break;
                    }
                }
            }
            if let Ok(mut s) = scan_state().lock() {
                s.list.done = idx + 1;
                s.list.passed = added;
                s.list.message = format!("Fetched {}/{} sources ({added} added)", idx + 1, sources.len());
            }
            if added >= 1000 {
                break;
            }
        }
        if added > 0 {
            let _ = state
                .proxies
                .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
        }
        if let Ok(mut s) = scan_state().lock() {
            s.list.running = false;
            s.list.phase = if cancel.load(Ordering::SeqCst) { "stopped" } else { "done" }.to_owned();
            s.list.finished_at = now_ms();
        }
    }

    let entries: Vec<(String, String)> = state
        .proxies
        .list()
        .into_iter()
        .filter(|p| p.enabled)
        .take(200)
        .map(|p| (p.id, p.url))
        .collect();
    let total = entries.len();
    if let Ok(mut s) = scan_state().lock() {
        s.job.phase = "testing".to_owned();
        s.job.total = total;
        s.job.done = 0;
        s.job.ready = 0;
        s.job.failed = 0;
        s.job.message = format!("Testing 0/{total} proxies…");
    }

    let sem = Arc::new(Semaphore::new(16));
    let mut handles = Vec::with_capacity(total);
    for (id, url) in entries {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let st = state.clone();
        handles.push(tokio::spawn(async move {
            let _p = permit;
            if cancel_flag().load(Ordering::SeqCst) {
                return;
            }
            let started = Instant::now();
            let exit = super::compatible_exit::Exit::Proxy { url };
            let ok = match super::native_exit_resolver::reqwest_client_for_exit(
                &st.backend.client,
                &exit,
            ) {
                Ok(c) => c
                    .head("https://cloudflare.com/cdn-cgi/trace")
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().as_u16() < 500),
                Err(_) => false,
            };
            let ms = started.elapsed().as_millis() as u64;
            if ok {
                st.proxies.record_ok(&id, ms);
            } else {
                st.proxies.record_fail(&id, now_ms(), 60_000);
            }
            if let Ok(mut s) = scan_state().lock() {
                s.job.done += 1;
                if ok {
                    s.job.ready += 1;
                } else {
                    s.job.failed += 1;
                }
                s.job.message = format!(
                    "Tested {}/{} ({} ready, {} failed)",
                    s.job.done, s.job.total, s.job.ready, s.job.failed
                );
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }
    let _ = state
        .proxies
        .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
    if let Ok(mut s) = scan_state().lock() {
        s.job.running = false;
        s.job.phase = if cancel.load(Ordering::SeqCst) { "stopped" } else { "done" }.to_owned();
        s.job.finished_at = now_ms();
        if s.job.total == 0 {
            s.job.message = "No proxies in pool to test".to_owned();
        }
    }
}
