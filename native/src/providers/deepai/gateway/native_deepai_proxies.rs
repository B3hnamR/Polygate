//! Native DeepAI clean-proxy scanner, `/deepai_code/theos` probe, Stage-2 chat verification,
//! atomic persistence (`<state_dir>/deepai/proxies/deepai_clean_proxies.json`), and
//! `"deepai-proxy-pool"` route synchronization.
//! Ports `backend/providers/deepai/proxies.ts` and `backend/providers/deepai/proxy-policy.ts`.
use super::native_deepai_proxy_probe::{
    DEEPAI_CLEAN_ROUTE_ID, Outcome, candidate_from_url, deepai_origin, is_route_attached,
    pick_scan_accounts, probe_chat, probe_checkin, sync_route as sync_route_raw,
};
use super::native_proxy_parser::{self, ProxyCandidate, SourceFetchItem};
use super::native_server::StandaloneState;
use super::proxy_sources::DEEPAI_PROXY_SOURCES;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

const MAX_SAVED_CLEAN: usize = 500;
const DEFAULT_TARGET_CLEAN: usize = 25;
const DEFAULT_MAX_CANDIDATES: usize = 10_000;
const DEFAULT_CONCURRENCY: usize = 64;
const DEFAULT_CHAT_VERIFY_LIMIT: usize = 10;
const COOLDOWN_STEPS_MS: &[u64] = &[2 * 60_000, 5 * 60_000, 15 * 60_000];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn clean_proxies_file(state_dir: &Path) -> PathBuf {
    state_dir
        .join("deepai")
        .join("proxies")
        .join("deepai_clean_proxies.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanProxy {
    pub url: String,
    pub proxy: String,
    pub proto: String,
    pub host: String,
    pub port: u16,
    pub latency_ms: u64,
    #[serde(default)]
    pub checked_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_checked_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_error: Option<String>,
}

impl CleanProxy {
    fn to_public(&self) -> Value {
        let mut o = json!({
            "url": self.url,
            "proto": self.proto,
            "latencyMs": self.latency_ms,
            "checkedAt": self.checked_at,
        });
        if let Some(m) = o.as_object_mut() {
            if let Some(ok) = self.chat_ok {
                m.insert("chatOk".into(), json!(ok));
            }
            if let Some(ms) = self.chat_latency_ms {
                m.insert("chatLatencyMs".into(), json!(ms));
            }
            if let Some(ref model) = self.chat_model {
                m.insert("chatModel".into(), json!(model));
            }
            if let Some(ts) = self.chat_checked_at {
                m.insert("chatCheckedAt".into(), json!(ts));
            }
            if let Some(ref err) = self.chat_error {
                m.insert("chatError".into(), json!(err));
            }
        }
        o
    }
}

#[derive(Debug, Clone)]
struct JobState {
    running: bool,
    phase: String,
    sources_total: usize,
    sources_done: usize,
    candidates_total: usize,
    tested: usize,
    clean: usize,
    chat_verified: usize,
    non_proxy_errors: usize,
    dirty: usize,
    message: String,
    error: Option<String>,
    started_at: u64,
    finished_at: u64,
    clear_gen: u64,
    cancel: Arc<AtomicBool>,
    stored: Vec<CleanProxy>,
    loaded_from: Option<PathBuf>,
    health: HashMap<String, (u32, u64)>,
}

impl Default for JobState {
    fn default() -> Self {
        Self {
            running: false,
            phase: "idle".to_owned(),
            sources_total: DEEPAI_PROXY_SOURCES.len(),
            sources_done: 0,
            candidates_total: 0,
            tested: 0,
            clean: 0,
            chat_verified: 0,
            non_proxy_errors: 0,
            dirty: 0,
            message: String::new(),
            error: None,
            started_at: 0,
            finished_at: 0,
            clear_gen: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            stored: Vec::new(),
            loaded_from: None,
            health: HashMap::new(),
        }
    }
}

fn hub() -> &'static Mutex<JobState> {
    static HUB: OnceLock<Mutex<JobState>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(JobState::default()))
}

fn sort_clean(list: &mut Vec<CleanProxy>) {
    list.sort_by_key(|p| {
        let rank = if p.chat_ok == Some(true) { 0u8 } else { 1u8 };
        let ms = if p.chat_ok == Some(true) {
            p.chat_latency_ms.filter(|&v| v > 0).unwrap_or(p.latency_ms)
        } else {
            p.latency_ms
        };
        (rank, ms)
    });
    list.truncate(MAX_SAVED_CLEAN);
}

fn ensure_loaded(g: &mut JobState, state_dir: &Path) {
    let path = clean_proxies_file(state_dir);
    if g.loaded_from.as_deref() == Some(path.as_path()) {
        return;
    }
    g.loaded_from = Some(path.clone());
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(mut list) = serde_json::from_slice::<Vec<CleanProxy>>(&bytes)
    {
        list.retain(|p| {
            !p.url.is_empty()
                && !p.proxy.is_empty()
                && p.port > 0
                && matches!(p.proto.as_str(), "http" | "socks4" | "socks4a" | "socks5")
        });
        sort_clean(&mut list);
        g.stored = list;
    } else {
        g.stored.clear();
    }
}

fn save_stored(state_dir: &Path, list: &[CleanProxy]) {
    let path = clean_proxies_file(state_dir);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(list) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}


fn sync_route(state_dir: &Path, stored: &[CleanProxy], attach: bool) {
    let urls: Vec<String> = stored.iter().map(|p| p.url.clone()).collect();
    let fastest = stored.first().map(|p| p.latency_ms);
    sync_route_raw(state_dir, urls, fastest, attach);
}

fn report_health(g: &mut JobState, url: &str, ok: bool, now: u64) {
    if ok {
        g.health.remove(url);
        return;
    }
    let fails = g.health.get(url).map_or(0, |(f, _)| *f) + 1;
    let wait = COOLDOWN_STEPS_MS[(fails as usize - 1).min(COOLDOWN_STEPS_MS.len() - 1)];
    g.health.insert(url.to_owned(), (fails, now + wait));
}

#[allow(dead_code)]
pub fn pick_clean_proxy(state_dir: &Path) -> Option<String> {
    let now = now_ms();
    let mut g = hub().lock().ok()?;
    ensure_loaded(&mut g, state_dir);
    if g.stored.is_empty() {
        return None;
    }
    let fresh = g
        .stored
        .iter()
        .find(|p| g.health.get(&p.url).is_none_or(|(_, until)| *until <= now));
    fresh
        .or_else(|| {
            g.stored
                .iter()
                .min_by_key(|p| g.health.get(&p.url).map_or(0, |(_, until)| *until))
        })
        .map(|p| p.proxy.clone())
}

pub fn status(state: &StandaloneState) -> Value {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded(&mut g, &state.backend.state_dir);
    let chat_verified = if g.running {
        g.chat_verified
    } else {
        g.stored.iter().filter(|p| p.chat_ok == Some(true)).count()
    };
    let proxies: Vec<Value> = g.stored.iter().take(50).map(CleanProxy::to_public).collect();
    let mut out = json!({
        "ok": true,
        "running": g.running,
        "phase": g.phase,
        "sourcesTotal": g.sources_total,
        "sourcesDone": g.sources_done,
        "candidatesTotal": g.candidates_total,
        "tested": g.tested,
        "clean": if g.running { g.clean } else { g.stored.len() },
        "chatVerified": chat_verified,
        "nonProxyErrors": g.non_proxy_errors,
        "dirty": g.dirty,
        "message": g.message,
        "startedAt": g.started_at,
        "finishedAt": g.finished_at,
        "routeAttached": is_route_attached(&settings),
        "cleanCount": g.stored.len(),
        "proxies": proxies,
    });
    if let (Some(err), Some(m)) = (g.error.as_ref(), out.as_object_mut()) {
        m.insert("error".into(), json!(err));
    }
    out
}


pub fn start_fix(state: &StandaloneState, val: &Value) -> Result<Value, String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = pick_scan_accounts(&settings);
    if accounts.is_empty() {
        return Err(
            "Add or enable at least one DeepAI account before running Fix Routing.".to_owned(),
        );
    }
    let from_pool = val.get("fromPool").and_then(Value::as_bool) == Some(true);
    let chat_model = val
        .get("chatModel")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("glm-5.3-flash")
        .trim()
        .to_owned();

    let (scan_gen, cancel, prior_clean) = {
        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded(&mut g, &state.backend.state_dir);
        if g.running {
            drop(g);
            return Ok(status(state));
        }
        let pool_cands: Vec<ProxyCandidate> = {
            let mut seen = HashSet::new();
            let mut v = Vec::new();
            for p in &g.stored {
                if seen.insert(p.url.clone()) {
                    v.push(ProxyCandidate {
                        url: p.url.clone(),
                        proxy: p.proxy.clone(),
                        proto: p.proto.clone(),
                        host: p.host.clone(),
                        port: p.port,
                    });
                }
            }
            for p in state.proxies.list() {
                if let Some(c) = candidate_from_url(&p.url)
                    && seen.insert(c.url.clone())
                {
                    v.push(c);
                }
            }
            v
        };
        if from_pool && pool_cands.is_empty() {
            return Err(
                "No alive proxies in the shared pool yet. Run \"Find alive proxies\" first."
                    .to_owned(),
            );
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let scan_gen = g.clear_gen;
        g.running = true;
        g.phase = if from_pool { "check" } else { "download" }.to_owned();
        g.sources_total = if from_pool { 0 } else { DEEPAI_PROXY_SOURCES.len() };
        g.sources_done = 0;
        g.candidates_total = if from_pool { pool_cands.len() } else { 0 };
        g.tested = 0;
        g.clean = 0;
        g.chat_verified = 0;
        g.non_proxy_errors = 0;
        g.dirty = 0;
        g.error = None;
        g.started_at = now_ms();
        g.finished_at = 0;
        g.cancel = cancel.clone();
        g.message = if from_pool {
            format!(
                "Checking {} alive pool proxies against DeepAI…",
                pool_cands.len()
            )
        } else {
            format!(
                "Downloading {} curated DeepAI proxy lists…",
                DEEPAI_PROXY_SOURCES.len()
            )
        };
        (scan_gen, cancel, pool_cands)
    };

    let st = state.clone();
    let origin = deepai_origin(&settings);
    let lane = super::native_deepai_app::effective_deepai_lane(&settings);
    tokio::spawn(async move {
        let candidates = if from_pool {
            prior_clean
        } else {
            let items: Vec<SourceFetchItem> = DEEPAI_PROXY_SOURCES
                .iter()
                .map(|&(h, u)| SourceFetchItem {
                    hint: h.to_owned(),
                    url: u.to_owned(),
                    custom_id: None,
                })
                .collect();
            let (mut downloaded, _, _) = native_proxy_parser::download_sources(
                &st.backend.client,
                items,
                DEFAULT_MAX_CANDIDATES,
                cancel.clone(),
                move |done, total, unique| {
                    if let Ok(mut g) = hub().lock()
                        && g.clear_gen == scan_gen
                    {
                        g.sources_done = done;
                        g.sources_total = total;
                        g.message = format!(
                            "Downloaded {done} of {total} sources ({unique} unique proxies)…"
                        );
                    }
                },
            )
            .await;
            let mut seen: HashSet<String> = prior_clean.iter().map(|c| c.url.clone()).collect();
            let mut all = prior_clean;
            native_proxy_parser::shuffle(&mut downloaded);
            for c in downloaded {
                if all.len() >= DEFAULT_MAX_CANDIDATES {
                    break;
                }
                if seen.insert(c.url.clone()) {
                    all.push(c);
                }
            }
            all
        };

        if cancel.load(Ordering::SeqCst) {
            if let Ok(mut g) = hub().lock()
                && g.clear_gen == scan_gen
            {
                g.running = false;
                g.phase = "stopped".to_owned();
                g.finished_at = now_ms();
                g.message = "Stopped before proxy verification started.".to_owned();
            }
            return;
        }
        if candidates.is_empty() {
            if let Ok(mut g) = hub().lock()
                && g.clear_gen == scan_gen
            {
                let msg = "No proxy addresses could be downloaded from the configured sources.";
                g.running = false;
                g.phase = "error".to_owned();
                g.error = Some(msg.to_owned());
                g.message = msg.to_owned();
                g.finished_at = now_ms();
            }
            return;
        }
        let total = candidates.len();
        if let Ok(mut g) = hub().lock()
            && g.clear_gen == scan_gen
        {
            g.phase = "check".to_owned();
            g.candidates_total = total;
            g.message = format!(
                "Checking {total} proxies for clean DeepAI check-in (target {DEFAULT_TARGET_CLEAN})…"
            );
        }

        let found = Arc::new(tokio::sync::Mutex::new(Vec::<CleanProxy>::new()));
        let found_urls = Arc::new(tokio::sync::Mutex::new(HashSet::<String>::new()));
        let sem = Arc::new(Semaphore::new(DEFAULT_CONCURRENCY));
        let (acct_key, acct_mid) = accounts[0].clone();
        let mut handles = Vec::new();
        for cand in candidates {
            if cancel.load(Ordering::SeqCst) || found.lock().await.len() >= DEFAULT_TARGET_CLEAN {
                break;
            }
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let st_c = st.clone();
            let origin_c = origin.clone();
            let lane_c = lane.clone();
            let key_c = acct_key.clone();
            let mid_c = acct_mid.clone();
            let found_c = found.clone();
            let urls_c = found_urls.clone();
            let cancel_c = cancel.clone();
            handles.push(tokio::spawn(async move {
                let _p = permit;
                if cancel_c.load(Ordering::SeqCst) || found_c.lock().await.len() >= DEFAULT_TARGET_CLEAN {
                    return;
                }
                let (outcome, ms) = probe_checkin(
                    &st_c.backend.client,
                    &cand,
                    &origin_c,
                    &lane_c,
                    &key_c,
                    mid_c.as_deref(),
                )
                .await;
                let added_clean = if matches!(outcome, Outcome::Clean) {
                    let is_new = urls_c.lock().await.insert(cand.url.clone());
                    if is_new {
                        let mut f = found_c.lock().await;
                        f.push(CleanProxy {
                            url: cand.url.clone(),
                            proxy: cand.proxy.clone(),
                            proto: cand.proto.clone(),
                            host: cand.host.clone(),
                            port: cand.port,
                            latency_ms: ms,
                            checked_at: now_ms(),
                            chat_ok: None,
                            chat_latency_ms: None,
                            chat_model: None,
                            chat_checked_at: None,
                            chat_error: None,
                        });
                        let len = f.len();
                        let batch = if len == 1 || len % 5 == 0 {
                            Some(f.clone())
                        } else {
                            None
                        };
                        Some((len, batch))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let persist_now = {
                    let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
                    if g.clear_gen != scan_gen {
                        return;
                    }
                    g.tested += 1;
                    match outcome {
                        Outcome::Clean => {
                            if let Some((len, batch)) = added_clean {
                                g.clean = len;
                                g.health.remove(&cand.url);
                                batch
                            } else {
                                None
                            }
                        }
                        Outcome::NonProxyError(_) => {
                            g.non_proxy_errors += 1;
                            None
                        }
                        Outcome::Dirty(_) => {
                            g.dirty += 1;
                            None
                        }
                    }
                };
                if let Some(batch) = persist_now {
                    let snapshot = {
                        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
                        if g.clear_gen != scan_gen {
                            return;
                        }
                        for p in batch {
                            if let Some(old) = g.stored.iter_mut().find(|x| x.url == p.url) {
                                *old = p;
                            } else {
                                g.stored.push(p);
                            }
                        }
                        sort_clean(&mut g.stored);
                        g.stored.clone()
                    };
                    save_stored(&st_c.backend.state_dir, &snapshot);
                    sync_route(&st_c.backend.state_dir, &snapshot, true);
                }
            }));
        }
        for h in handles {
            let _ = h.await;
        }

        let mut final_found = std::mem::take(&mut *found.lock().await);
        sort_clean(&mut final_found);
        let mut failed_urls = HashSet::<String>::new();
        let mut chat_passed = 0usize;
        if !final_found.is_empty() && !cancel.load(Ordering::SeqCst) {
            let test_len = final_found.len().min(DEFAULT_CHAT_VERIFY_LIMIT);
            if let Ok(mut g) = hub().lock()
                && g.clear_gen == scan_gen
            {
                g.message = format!(
                    "Verifying real chat completion through {test_len} clean DeepAI proxies…"
                );
            }
            for entry in final_found.iter_mut().take(test_len) {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let (res, proxy_fail) = probe_chat(
                    &st.backend.client,
                    &entry.proxy,
                    &origin,
                    &lane,
                    &acct_key,
                    acct_mid.as_deref(),
                    &chat_model,
                )
                .await;
                let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
                entry.chat_ok = Some(ok);
                entry.chat_latency_ms = res.get("latencyMs").and_then(Value::as_u64);
                entry.chat_model = Some(chat_model.clone());
                entry.chat_checked_at = Some(now_ms());
                if ok {
                    entry.chat_error = None;
                    chat_passed += 1;
                } else {
                    entry.chat_error = res
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    if proxy_fail {
                        failed_urls.insert(entry.url.clone());
                    }
                }
                if let Ok(mut g) = hub().lock()
                    && g.clear_gen == scan_gen
                {
                    g.chat_verified = chat_passed;
                }
            }
        }
        if chat_passed > 0 && !failed_urls.is_empty() {
            final_found.retain(|p| !failed_urls.contains(&p.url));
        }
        let stopped = cancel.load(Ordering::SeqCst);
        let saved_opt = {
            let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
            if g.clear_gen != scan_gen {
                return;
            }
            if !final_found.is_empty() {
                if stopped {
                    for p in &final_found {
                        if let Some(old) = g.stored.iter_mut().find(|x| x.url == p.url) {
                            *old = p.clone();
                        } else {
                            g.stored.push(p.clone());
                        }
                    }
                } else {
                    g.stored = final_found.clone();
                }
                sort_clean(&mut g.stored);
            }
            g.running = false;
            g.phase = if stopped { "stopped" } else { "done" }.to_owned();
            g.clean = g.stored.len();
            g.chat_verified = g.stored.iter().filter(|p| p.chat_ok == Some(true)).count();
            g.finished_at = now_ms();
            g.message = if !final_found.is_empty() {
                format!(
                    "{}Found {} clean DeepAI proxies ({} chat-verified) ({} checked) and attached DeepAI Clean Proxies.",
                    if stopped { "Stopped. " } else { "" },
                    final_found.len(),
                    g.chat_verified,
                    g.tested,
                )
            } else {
                format!(
                    "{}No clean DeepAI proxy responded from {} checked candidates.",
                    if stopped { "Stopped. " } else { "" },
                    g.tested,
                )
            };
            (!final_found.is_empty()).then(|| g.stored.clone())
        };
        if let Some(snap) = saved_opt {
            save_stored(&st.backend.state_dir, &snap);
            sync_route(&st.backend.state_dir, &snap, true);
        }
    });
    Ok(status(state))
}

pub fn stop(state: &StandaloneState) -> Value {
    if let Ok(g) = hub().lock() {
        g.cancel.store(true, Ordering::SeqCst);
    }
    status(state)
}

pub async fn test_model(state: &StandaloneState, val: &Value) -> Result<Value, String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = pick_scan_accounts(&settings);
    let Some((api_key, machine_id)) = accounts.first() else {
        return Err("Add or enable at least one DeepAI account before testing a model through DeepAI proxies.".to_owned());
    };
    let model = val
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("deepseek-v4.1-flash")
        .trim()
        .to_owned();
    let explicit = val
        .get("proxyUrl")
        .or_else(|| val.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let candidates: Vec<String> = if let Some(u) = explicit {
        vec![u]
    } else {
        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded(&mut g, &state.backend.state_dir);
        g.stored.iter().take(3).map(|p| p.proxy.clone()).collect()
    };
    if candidates.is_empty() {
        return Err("No saved DeepAI clean proxies found. Run Fix Routing first.".to_owned());
    }
    let origin = deepai_origin(&settings);
    let lane = super::native_deepai_app::effective_deepai_lane(&settings);
    let mut last = json!({ "ok": false, "status": 0, "latencyMs": 0, "model": model, "proxy": "", "error": "No proxy tested" });
    for proxy_url in candidates {
        let (res, proxy_fail) = probe_chat(
            &state.backend.client,
            &proxy_url,
            &origin,
            &lane,
            api_key,
            machine_id.as_deref(),
            &model,
        )
        .await;
        let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let ms = res.get("latencyMs").and_then(Value::as_u64);
        let snap = {
            let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
            ensure_loaded(&mut g, &state.backend.state_dir);
            if let Some(entry) = g
                .stored
                .iter_mut()
                .find(|p| p.url == proxy_url || p.proxy == proxy_url)
            {
                entry.chat_ok = Some(ok);
                entry.chat_latency_ms = ms;
                entry.chat_model = Some(model.clone());
                entry.chat_checked_at = Some(now_ms());
                entry.chat_error = if ok {
                    None
                } else {
                    res.get("error").and_then(Value::as_str).map(str::to_owned)
                };
            }
            if ok {
                report_health(&mut g, &proxy_url, true, now_ms());
            } else if proxy_fail {
                report_health(&mut g, &proxy_url, false, now_ms());
            }
            sort_clean(&mut g.stored);
            g.stored.clone()
        };
        save_stored(&state.backend.state_dir, &snap);
        if ok {
            sync_route(&state.backend.state_dir, &snap, false);
            return Ok(res);
        }
        last = res;
    }
    Ok(last)
}

pub async fn retest(state: &StandaloneState, val: &Value) -> Result<Value, String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = pick_scan_accounts(&settings);
    let Some((api_key, machine_id)) = accounts.first() else {
        return Err("Add or enable at least one DeepAI account before re-testing DeepAI proxies.".to_owned());
    };
    let model = val
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("glm-5.3-flash")
        .trim()
        .to_owned();
    let prune_dead = val
        .get("pruneDead")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let (snapshot, scan_gen, cancel) = {
        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded(&mut g, &state.backend.state_dir);
        if g.running {
            return Err("A DeepAI proxy scan is currently running. Wait for it to finish or stop it first.".to_owned());
        }
        if g.stored.is_empty() {
            return Err("No saved DeepAI proxies to re-test. Run Fix Routing first.".to_owned());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        g.running = true;
        g.phase = "check".to_owned();
        g.error = None;
        g.cancel = cancel.clone();
        g.message = format!("Re-testing {} DeepAI proxies…", g.stored.len());
        (g.stored.clone(), g.clear_gen, cancel)
    };
    let origin = deepai_origin(&settings);
    let lane = super::native_deepai_app::effective_deepai_lane(&settings);
    let mut keep = Vec::new();
    let mut passed = 0usize;
    let total = snapshot.len();
    for mut entry in snapshot {
        if cancel.load(Ordering::SeqCst) {
            keep.push(entry);
            continue;
        }
        let (res, proxy_fail) = probe_chat(
            &state.backend.client,
            &entry.proxy,
            &origin,
            &lane,
            api_key,
            machine_id.as_deref(),
            &model,
        )
        .await;
        let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
        entry.chat_ok = Some(ok);
        entry.chat_latency_ms = res.get("latencyMs").and_then(Value::as_u64);
        entry.chat_model = Some(model.clone());
        entry.chat_checked_at = Some(now_ms());
        if ok {
            entry.chat_error = None;
            passed += 1;
            keep.push(entry);
        } else {
            entry.chat_error = res.get("error").and_then(Value::as_str).map(str::to_owned);
            if !prune_dead || !proxy_fail {
                keep.push(entry);
            }
        }
    }
    sort_clean(&mut keep);
    let saved = {
        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
        if g.clear_gen == scan_gen {
            g.stored = keep.clone();
            g.running = false;
            g.phase = if cancel.load(Ordering::SeqCst) { "stopped" } else { "done" }.to_owned();
            g.clean = g.stored.len();
            g.chat_verified = g.stored.iter().filter(|p| p.chat_ok == Some(true)).count();
            g.finished_at = now_ms();
            g.message = format!(
                "Re-tested {total} DeepAI proxies: {passed} answered {model}.",
            );
            true
        } else {
            false
        }
    };
    if saved {
        save_stored(&state.backend.state_dir, &keep);
        sync_route(&state.backend.state_dir, &keep, !keep.is_empty());
    }
    Ok(status(state))
}

pub fn remove(state: &StandaloneState, target: &str) -> Value {
    let t = target.trim();
    let (is_empty, snap) = {
        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded(&mut g, &state.backend.state_dir);
        g.stored.retain(|p| p.url != t && p.proxy != t);
        g.health.remove(t);
        sort_clean(&mut g.stored);
        g.clean = g.stored.len();
        g.chat_verified = g.stored.iter().filter(|p| p.chat_ok == Some(true)).count();
        (g.stored.is_empty(), g.stored.clone())
    };
    if is_empty {
        return clear(state);
    }
    save_stored(&state.backend.state_dir, &snap);
    sync_route(&state.backend.state_dir, &snap, false);
    status(state)
}

pub fn clear(state: &StandaloneState) -> Value {
    {
        let mut g = hub().lock().unwrap_or_else(|e| e.into_inner());
        g.cancel.store(true, Ordering::SeqCst);
        g.clear_gen = g.clear_gen.wrapping_add(1);
        g.running = false;
        g.phase = "idle".to_owned();
        g.stored.clear();
        g.health.clear();
        g.clean = 0;
        g.chat_verified = 0;
        g.tested = 0;
        g.candidates_total = 0;
        g.non_proxy_errors = 0;
        g.dirty = 0;
        g.error = None;
        g.message = "Cleared DeepAI clean proxy routing and restored default routing.".to_owned();
    }
    let _ = std::fs::remove_file(clean_proxies_file(&state.backend.state_dir));
    let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
        if let Some(arr) = s.get_mut("routes").and_then(Value::as_array_mut)
            && let Some(r) = arr
                .iter_mut()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(DEEPAI_CLEAN_ROUTE_ID))
                .and_then(Value::as_object_mut)
        {
            r.insert("enabled".into(), json!(false));
            r.insert("poolUrls".into(), json!([]));
            r.insert("poolCount".into(), json!(0));
            r.remove("latency");
            r.insert("status".into(), json!("No clean DeepAI proxy yet"));
        }
        if let Some(arr) = s.get_mut("providers").and_then(Value::as_array_mut)
            && let Some(prov) = arr
                .iter_mut()
                .find(|p| {
                    p.get("id").and_then(Value::as_str) == Some("deepai")
                        || p.get("kind").and_then(Value::as_str) == Some("deepai")
                })
                .and_then(Value::as_object_mut)
            && let Some(r) = prov.get_mut("routes").and_then(Value::as_object_mut)
        {
            let ids: Vec<Value> = r
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|v| v.as_str() != Some(DEEPAI_CLEAN_ROUTE_ID))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                prov.remove("routes");
            } else {
                r.insert("ids".into(), Value::Array(ids));
            }
        }
        Ok::<_, ()>(())
    });
    status(state)
}
