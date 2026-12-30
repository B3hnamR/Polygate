//! Background shared proxy engine (alive HTTPS check via `cdn-cgi/trace`) and
//! two-stage OpenCode pool funnel (API catalog check + real model completion check).
//! Ports `backend/proxy-engine.ts` and `backend/pool.ts`.
pub use super::native_pool_funnel::{attach_pool_route, start_opencode_test};
use super::native_proxy_parser::{self, MAX_CANDIDATES, ProxyCandidate, SourceFetchItem};
use super::native_server::StandaloneState;
use super::proxy_sources::PROXY_SOURCES;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

const DEFAULT_ALIVE_URL: &str = "https://cloudflare.com/cdn-cgi/trace";
const DEFAULT_API_URL: &str = "https://opencode.ai/inference/v1/models";

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn next_utc_midnight_ms(now: u64) -> u64 {
    let day = 86_400_000u64;
    ((now / day) + 1) * day
}

fn alive_url() -> String {
    std::env::var("POLYGATE_POOL_ALIVE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ALIVE_URL.to_owned())
}

pub fn api_url() -> String {
    std::env::var("POLYGATE_POOL_API_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API_URL.to_owned())
}

#[derive(Default, Clone)]
struct EngineJob {
    cancel: Arc<AtomicBool>,
    running: bool,
    kind: String,
    phase: String,
    total: usize,
    done: usize,
    passed: usize,
    message: String,
    warning: String,
    started_at: u64,
    finished_at: u64,
}

#[derive(Default, Clone)]
pub(super) struct PoolJob {
    pub running: bool,
    pub phase: String,
    pub total: usize,
    pub done: usize,
    pub ready: usize,
    pub failed: usize,
    pub message: String,
    pub started_at: u64,
    pub finished_at: u64,
    pub deep: bool,
}

#[derive(Default, Clone)]
pub(super) struct ApiScan {
    pub running: bool,
    pub at: u64,
    pub checked: usize,
    pub passed: usize,
    pub message: String,
}

#[derive(Default)]
pub(super) struct ScanState {
    list: EngineJob,
    pub job: PoolJob,
    pub api: ApiScan,
}

pub(super) fn scan_state() -> &'static Mutex<ScanState> {
    static ST: OnceLock<Mutex<ScanState>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(ScanState::default()))
}

// A stopped worker must never publish to a replacement job.
fn active_list(cancel: &Arc<AtomicBool>) -> Option<std::sync::MutexGuard<'static, ScanState>> {
    let state = scan_state().lock().ok()?;
    (state.list.running && Arc::ptr_eq(&state.list.cancel, cancel) &&
        !cancel.load(Ordering::SeqCst)).then_some(state)
}

pub(super) fn job_cancel() -> &'static Arc<AtomicBool> {
    static FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    FLAG.get_or_init(|| Arc::new(AtomicBool::new(false)))
}

fn list_to_json(l: &EngineJob) -> Value {
    json!({
        "running": l.running,
        "kind": if l.kind.is_empty() { "idle" } else { l.kind.as_str() },
        "phase": if l.phase.is_empty() { "idle" } else { l.phase.as_str() },
        "total": l.total,
        "done": l.done,
        "passed": l.passed,
        "message": l.message,
        "warning": l.warning,
        "startedAt": l.started_at,
        "finishedAt": l.finished_at,
    })
}

pub fn job_snapshot(live_ready: usize) -> Value {
    let j = scan_state()
        .lock()
        .ok()
        .map(|s| s.job.clone())
        .unwrap_or_default();
    json!({
        "running": j.running,
        "phase": if j.phase.is_empty() { "idle" } else { j.phase.as_str() },
        "total": j.total,
        "done": j.done,
        "ready": if j.running { j.ready } else { live_ready },
        "failed": j.failed,
        "message": j.message,
        "startedAt": j.started_at,
        "finishedAt": j.finished_at,
        "deep": j.deep,
    })
}

pub fn list_snapshot() -> Value {
    let l = scan_state()
        .lock()
        .ok()
        .map(|s| s.list.clone())
        .unwrap_or_default();
    list_to_json(&l)
}

pub fn api_snapshot(gate_ms: u64) -> Value {
    let a = scan_state()
        .lock()
        .ok()
        .map(|s| s.api.clone())
        .unwrap_or_default();
    json!({
        "running": a.running,
        "at": a.at,
        "checked": a.checked,
        "passed": a.passed,
        "message": a.message,
        "gate": gate_ms,
        "url": api_url(),
    })
}

pub fn stop_scan() -> Value {
    job_cancel().store(true, Ordering::SeqCst);
    let now = now_ms();
    if let Ok(mut s) = scan_state().lock() {
        s.list.stop(now);
        if s.job.running {
            s.job.running = false;
            s.job.phase = "stopped".to_owned();
            s.job.message = "Stopped.".to_owned();
            s.job.finished_at = now;
        }
        s.api.running = false;
    }
    json!({ "ok": true, "running": false })
}

pub(super) fn read_pool_tuning(settings: &Value) -> (u64, u64, usize, usize, bool) {
    let p = settings.get("pool");
    let gate_ms = p
        .and_then(|o| o.get("apiMaxLatencyMs"))
        .and_then(Value::as_u64)
        .unwrap_or(2_500)
        .clamp(200, 30_000);
    let timeout_sec = p
        .and_then(|o| o.get("apiTimeoutSec"))
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(2, 30);
    let max_tested = p
        .and_then(|o| o.get("maxTested"))
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .clamp(1, 500) as usize;
    let concurrency = p
        .and_then(|o| o.get("concurrency"))
        .and_then(Value::as_u64)
        .unwrap_or(6)
        .clamp(1, 32) as usize;
    let deep_test = p
        .and_then(|o| o.get("deepTest"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    (gate_ms, timeout_sec, max_tested, concurrency, deep_test)
}

fn collect_source_items(settings: &Value) -> Vec<SourceFetchItem> {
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
                let cid = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                out.push(SourceFetchItem {
                    hint: proto,
                    url: url.to_owned(),
                    custom_id: cid,
                });
            }
        }
    }
    if use_builtin {
        for &(proto, url) in PROXY_SOURCES {
            out.push(SourceFetchItem {
                hint: proto.to_owned(),
                url: url.to_owned(),
                custom_id: None,
            });
        }
    }
    out
}

fn update_source_stats(state_dir: &std::path::Path, outcomes: &[native_proxy_parser::SourceFetchOutcome]) {
    if outcomes.is_empty() {
        return;
    }
    let ts = now_ms();
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(arr) = s
            .pointer_mut("/proxyLists/sources")
            .and_then(Value::as_array_mut)
        {
            for out in outcomes {
                if let Some(item) = arr
                    .iter_mut()
                    .find(|v| v.get("id").and_then(Value::as_str) == Some(out.custom_id.as_str()))
                    .and_then(Value::as_object_mut)
                {
                    item.insert("lastAt".into(), json!(ts));
                    item.insert("lastCount".into(), json!(out.count));
                    if let Some(ref err) = out.error {
                        item.insert("lastError".into(), json!(err));
                    } else {
                        item.remove("lastError");
                    }
                }
            }
        }
        Ok::<_, ()>(())
    });
}

pub(super) async fn check_alive_one(
    client: &reqwest::Client,
    proxy_url: &str,
    target: &str,
    timeout: Duration,
) -> Option<(u64, Option<String>)> {
    super::proxy_pool::validate_proxy_url(proxy_url).ok()?;
    let started = Instant::now();
    let exit = super::compatible_exit::Exit::Proxy {
        url: proxy_url.to_owned(),
    };
    let c = super::native_exit_resolver::reqwest_client_for_exit(client, &exit).ok()?;
    let is_trace = target.contains("/cdn-cgi/trace");
    let is_no_content = target.ends_with("/generate_204");
    let mut req = c.get(target).timeout(timeout);
    if is_trace || is_no_content {
        req = req
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
            .header(reqwest::header::ACCEPT, "text/plain");
    } else {
        req = req
            .header(reqwest::header::AUTHORIZATION, "Bearer public")
            .header(reqwest::header::USER_AGENT, "opencode/latest/2.1.4/cli")
            .header(reqwest::header::ACCEPT, "application/json");
    }
    let resp = req.send().await.ok()?;
    let status = resp.status().as_u16();
    let text = resp.text().await.ok()?;
    let ms = started.elapsed().as_millis() as u64;
    if is_trace {
        let mut exit_ip = None;
        let mut has_ts = false;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("ip=") {
                let t = v.trim();
                if !t.is_empty() {
                    exit_ip = Some(t.to_owned());
                }
            } else if let Some(v) = line.strip_prefix("ts=")
                && v.trim().bytes().next().is_some_and(|b| b.is_ascii_digit())
            {
                has_ts = true;
            }
        }
        return (status == 200 && exit_ip.is_some() && has_ts).then_some((ms, exit_ip));
    }
    if is_no_content {
        return (status == 204).then_some((ms, None));
    }
    (status == 200 && text.contains("\"id\"")).then_some((ms, None))
}

impl EngineJob {
    fn stop(&mut self, now: u64) {
        if self.running {
            self.cancel.store(true, Ordering::SeqCst);
            self.running = false;
            self.phase = "stopped".into();
            self.message = "Stopped.".into();
            self.finished_at = now;
        }
    }

    fn finish_alive(&mut self, total: usize, fast_count: usize, gate_ms: u64, stopped: bool) {
        let warn = self.warning.clone();
        self.running = false;
        self.phase = if stopped { "stopped" } else { "done" }.to_owned();
        self.passed = fast_count;
        self.finished_at = now_ms();
        self.total = total;
        if total == 0 {
            self.done = 0;
            self.message = if stopped {
                "Stopped.".into()
            } else if !warn.is_empty() {
                warn
            } else {
                "No proxy addresses were found.".into()
            };
            return;
        }
        let prefix = if stopped { "Stopped. " } else { "" };
        let verb = if fast_count == 1 { "was" } else { "were" };
        let mut msg = format!(
            "{prefix}{fast_count} of {total} passed the HTTPS alive check within {gate_ms} ms and {verb} added to the pool."
        );
        if !warn.is_empty() {
            msg.push(' ');
            msg.push_str(&warn);
        }
        self.message = msg;
    }
}

fn valid_candidate(c: &ProxyCandidate) -> bool {
    if !matches!(c.proto.as_str(), "http" | "socks5" | "socks4" | "socks4a") {
        return false;
    }
    [&c.url, &c.proxy].into_iter().all(|raw| {
        raw.split_once("://").is_some_and(|(scheme, _)| scheme == c.proto)
            && reqwest::Url::parse(raw).is_ok_and(|url| {
                url.host_str() == Some(c.host.as_str())
                    && url.port_or_known_default() == Some(c.port)
                    && matches!(url.path(), "" | "/")
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
    })
}

async fn run_alive_phase(
    state: StandaloneState,
    list: Vec<ProxyCandidate>,
    gate_ms: u64,
    probe: (u64, String),
    provider_after: String,
    select_after: bool,
    cancel: Arc<AtomicBool>,
) {
    let mut list = list;
    list.retain(valid_candidate);
    let total = list.len();
    if total == 0 {
        if let Some(mut s) = active_list(&cancel) {
            s.list.finish_alive(0, 0, gate_ms, cancel.load(Ordering::SeqCst));
        }
        return;
    }

    if let Some(mut s) = active_list(&cancel) {
        s.list.phase = "check".to_owned();
        s.list.done = 0;
        s.list.total = total;
        s.list.passed = 0;
        s.list.message = format!("Checking {total} proxies for HTTPS connectivity…");
    }

    let (timeout_sec, target) = probe;
    let timeout = Duration::from_secs(timeout_sec);
    let sem = Arc::new(Semaphore::new(80));
    let verified = Arc::new(tokio::sync::Mutex::new(Vec::<(String, u64, Option<String>, u64)>::new()));
    let mut handles = Vec::with_capacity(total);
    for cand in list {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let client = state.backend.client.clone();
        let target = target.clone();
        let verified = verified.clone();
        let cancel_c = cancel.clone();
        handles.push(tokio::spawn(async move {
            let _p = permit;
            if cancel_c.load(Ordering::SeqCst) {
                return;
            }
            let ok = check_alive_one(&client, &cand.proxy, &target, timeout).await;
            let passed_fast = if let Some((ms, exit_ip)) = ok
                && ms <= gate_ms
            {
                verified.lock().await.push((cand.proxy, ms, exit_ip, now_ms()));
                true
            } else {
                false
            };
            if let Some(mut s) = active_list(&cancel_c) {
                s.list.done += 1;
                if passed_fast {
                    s.list.passed += 1;
                }
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }

    let fast = std::mem::take(&mut *verified.lock().await);
    let fast_count = fast.len();
    let Some(mut current) = active_list(&cancel) else { return };
    if !fast.is_empty() {
        state.proxies.upsert_verified(fast);
        let _ = state
            .proxies
            .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
    }
    current.list.finish_alive(total, fast_count, gate_ms, false);
    drop(current);
    if !cancel.load(Ordering::SeqCst) && provider_after == "opencode" && fast_count > 0 {
        let _ = start_opencode_test(&state, true, true, Some(select_after), None);
    }
}

/// Backs `POST /admin/proxies/scan` ("Find alive proxies"): downloads sources, checks HTTPS
/// connectivity, and saves ONLY alive proxies that pass the latency gate.
pub fn start_alive_scan(state: &StandaloneState, provider_after: &str, select_after: bool) -> Value {
    let now = now_ms();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let (gate_ms, timeout_sec, _, _, _) = read_pool_tuning(&settings);
    let mut slot = scan_state().lock().unwrap_or_else(|e| e.into_inner());
    if slot.list.running {
        drop(slot);
        return json!({
            "ok": true,
            "running": true,
            "ready": state.proxies.ready_count(now),
            "total": state.proxies.total_count(),
        });
    }

    let sources = collect_source_items(&settings);
    if sources.is_empty() {
        let msg = "No lists to download: add a list link or switch the public lists back on.";
        {
            slot.list = EngineJob {
                running: false,
                kind: "scan".to_owned(),
                phase: "error".to_owned(),
                message: msg.to_owned(),
                started_at: now,
                finished_at: now,
                ..Default::default()
            };
        }
        drop(slot);
        return json!({
            "ok": false,
            "running": false,
            "error": msg,
            "total": state.proxies.total_count(),
        });
    }

    slot.list = EngineJob {
        running: true,
        kind: "scan".to_owned(),
        phase: "download".to_owned(),
        total: sources.len(),
        message: "Downloading public proxy lists…".to_owned(),
        started_at: now,
        ..Default::default()
    };
    let cancel = slot.list.cancel.clone();
    drop(slot);

    let st = state.clone();
    let prov = provider_after.to_owned();
    tokio::spawn(async move {
        let progress = cancel.clone();
        let src_len = sources.len();
        let (list, outcomes, warn) = native_proxy_parser::download_sources(
            &st.backend.client,
            sources,
            MAX_CANDIDATES,
            cancel.clone(),
            move |done, total, unique| {
                if let Some(mut s) = active_list(&progress) {
                    s.list.done = done;
                    s.list.total = total;
                    s.list.message = format!(
                        "Downloaded {done} of {src_len} lists ({unique} proxy addresses)…"
                    );
                }
            },
        )
        .await;
        if cancel.load(Ordering::SeqCst) { return; }
        update_source_stats(&st.backend.state_dir, &outcomes);
        if let Some(w) = warn
            && let Some(mut s) = active_list(&cancel)
        {
            s.list.warning = w;
        }
        run_alive_phase(st, list, gate_ms, (timeout_sec, alive_url()), prov, select_after, cancel).await;
    });
    json!({
        "ok": true,
        "running": true,
        "ready": state.proxies.ready_count(now),
        "total": state.proxies.total_count(),
    })
}

/// Backs `POST /admin/proxies/import` when pasted text (proxies and/or list links) is provided.
pub fn start_import_scan(
    state: &StandaloneState,
    text: String,
    proto_hint: String,
    provider_after: String,
    select_after: bool,
) -> Value {
    let now = now_ms();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let (gate_ms, timeout_sec, _, _, _) = read_pool_tuning(&settings);
    let mut slot = scan_state().lock().unwrap_or_else(|e| e.into_inner());
    if slot.list.running {
        drop(slot);
        return json!({
            "ok": true,
            "running": true,
            "ready": state.proxies.ready_count(now),
            "total": state.proxies.total_count(),
        });
    }

    slot.list = EngineJob {
        running: true,
        kind: "import".to_owned(),
        phase: "check".to_owned(),
        message: "Reading the list…".to_owned(),
        started_at: now,
        ..Default::default()
    };
    let cancel = slot.list.cancel.clone();
    drop(slot);

    let st = state.clone();
    tokio::spawn(async move {
        let (links, rest) = native_proxy_parser::split_links(&text);
        let (mut all, warn) = native_proxy_parser::parse_proxy_text(&rest, &proto_hint, false);
        let mut seen: HashSet<String> = all.iter().map(|c| c.url.clone()).collect();
        let mut warning = warn;
        if !links.is_empty() {
            if let Some(mut s) = active_list(&cancel) {
                s.list.phase = "download".to_owned();
                s.list.total = links.len();
                s.list.done = 0;
                s.list.message = format!("Downloading {} list(s)…", links.len());
            }
            for (i, link) in links.iter().enumerate() {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let (found, err) =
                    native_proxy_parser::fetch_list(&st.backend.client, link, &proto_hint).await;
                if err.as_deref() == Some(native_proxy_parser::TLS_PROXY_UNSUPPORTED) {
                    warning = err;
                }
                for c in found {
                    if seen.insert(c.url.clone()) {
                        all.push(c);
                    }
                }
                if let Some(mut s) = active_list(&cancel) {
                    s.list.done = i + 1;
                }
            }
        }
        if all.len() > MAX_CANDIDATES {
            native_proxy_parser::shuffle(&mut all);
            all.truncate(MAX_CANDIDATES);
        }
        if let Some(w) = warning
            && let Some(mut s) = active_list(&cancel)
        {
            s.list.warning = w;
        }
        run_alive_phase(st, all, gate_ms, (timeout_sec, alive_url()), provider_after, select_after, cancel).await;
    });
    json!({
        "ok": true,
        "running": true,
        "ready": state.proxies.ready_count(now),
        "total": state.proxies.total_count(),
    })
}

#[cfg(test)]
#[path = "alive_tests.rs"]
mod alive_tests;

#[test]
fn import_candidates_reject_scheme_and_endpoint_drift_before_scheduling() {
    for mixed in [false, true] {
        let mut input = "https://alice:secret@8.8.8.8:443".to_owned();
        if mixed {
            input.push_str("\n9.9.9.9:80");
        }
        let (mut list, warning) = native_proxy_parser::parse_proxy_text(&input, "http", false);
        let warning = warning.unwrap();
        assert!(warning.contains("TLS-to-proxy") && !warning.contains("secret"));
        list.retain(valid_candidate);
        let mut job = EngineJob {
            running: true,
            total: 3,
            warning,
            ..Default::default()
        };
        job.finish_alive(list.len(), 0, 100, false);
        assert!(!job.running);
        assert_eq!(job.total, usize::from(mixed));
        assert!(job.message.contains("TLS-to-proxy") && !job.message.contains("secret"));
    }
    let (list, _) = native_proxy_parser::parse_proxy_text("http://alice:secret@8.8.8.8:80", "http", false);
    let base = &list[0];
    assert!(valid_candidate(base));
    for (proto, proxy) in [
        ("http", "https://alice:secret@8.8.8.8:443"),
        ("socks5", "https://alice:bad%ZZ@8.8.8.8:443"),
        ("http", "socks4a://alice:secret@8.8.8.8:1080"),
        ("https", "http://alice:secret@8.8.8.8:80"),
        ("http", "http://9.9.9.9:80"),
        ("http", "http://8.8.8.8:8080"),
    ] {
        let mut entry = base.clone();
        entry.proto = proto.into();
        entry.proxy = proxy.into();
        assert!(!valid_candidate(&entry));
    }
    let mut entry = base.clone();
    entry.url = "https://8.8.8.8:80".into();
    assert!(!valid_candidate(&entry));
}
