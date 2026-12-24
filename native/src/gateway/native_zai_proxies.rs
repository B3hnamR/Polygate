//! Z.ai proxy filter state, background verification job with cancellation,
//! shared-pool ingestion, Fetch & Verify, Recheck, GeoIP country lookup, and
//! ledger clearing (`used`/`bad`/`dead`/`all`).
//! Mirrors `backend/providers/zai/proxies.ts` without wiping `settings.zai.proxies`.
use super::native_proxy_parser::{self, SourceFetchItem};
use super::native_server::StandaloneState;
use super::proxy_sources::PROXY_SOURCES;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

const VERIFY_CONCURRENCY: usize = 24;
const MAX_FETCH_CANDIDATES: usize = 1_500;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn gen_data_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("zai").join("generator")
}

#[derive(Clone, Debug, Default)]
struct VerifyJob {
    running: bool,
    total: usize,
    done: usize,
    verified: usize,
    failed: usize,
    started_at: u64,
    finished_at: u64,
    error: String,
    cancel: Arc<AtomicBool>,
}

impl VerifyJob {
    fn to_json(&self) -> Value {
        json!({
            "running": self.running,
            "total": self.total,
            "done": self.done,
            "verified": self.verified,
            "failed": self.failed,
            "startedAt": self.started_at,
            "finishedAt": self.finished_at,
            "error": self.error,
        })
    }
}

fn jobs() -> &'static Mutex<HashMap<PathBuf, VerifyJob>> {
    static JOBS: OnceLock<Mutex<HashMap<PathBuf, VerifyJob>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn read_json_file(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or(Value::Null)
}

fn read_ledger_urls(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|txt| {
            txt.lines()
                .filter_map(|l| l.split('\t').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn host_of_url(raw: &str) -> Option<String> {
    url::Url::parse(raw.trim())
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_owned()))
        .filter(|h| !h.is_empty())
}

/// Parses an `ip-api.com/batch?fields=query,countryCode` JSON array response.
pub fn parse_ip_api_batch(body: &str) -> Vec<(String, String)> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let query = item.get("query").and_then(Value::as_str)?.trim().to_owned();
            let cc = item
                .get("countryCode")
                .and_then(Value::as_str)?
                .trim()
                .to_ascii_uppercase();
            (!query.is_empty() && !cc.is_empty()).then_some((query, cc))
        })
        .collect()
}

fn push_unique_url(out: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let u = raw.trim();
    if !u.is_empty() && seen.insert(u.to_owned()) {
        out.push(u.to_owned());
    }
}

fn collect_verify_urls(
    settings: &Value,
    shared_pool: &[super::proxy_pool::ProxyEntry],
    pool_doc: &Value,
    action: &str,
    explicit: Option<&Vec<Value>>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = explicit {
        for item in arr {
            if let Some(u) = item.as_str() {
                push_unique_url(&mut out, &mut seen, u);
            }
        }
        return out.into_iter().take(500).collect();
    }
    if action == "recheck" {
        if let Some(map) = pool_doc.as_object() {
            for (k, v) in map {
                let u = v.get("url").and_then(Value::as_str).unwrap_or(k);
                push_unique_url(&mut out, &mut seen, u);
            }
        }
        if let Some(arr) = settings.pointer("/zai/proxies").and_then(Value::as_array) {
            for item in arr {
                if let Some(u) = item
                    .get("url")
                    .and_then(Value::as_str)
                    .or_else(|| item.as_str())
                {
                    push_unique_url(&mut out, &mut seen, u);
                }
            }
        }
        return out.into_iter().take(500).collect();
    }
    // For "verify" and "all": always pull from shared alive pool + saved Z.ai proxies.
    for p in shared_pool {
        if p.enabled {
            push_unique_url(&mut out, &mut seen, &p.url);
        }
    }
    if let Some(arr) = settings.pointer("/zai/proxies").and_then(Value::as_array) {
        for item in arr {
            if let Some(u) = item
                .get("url")
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
            {
                push_unique_url(&mut out, &mut seen, u);
            }
        }
    }
    if let Some(arr) = settings.get("proxies").and_then(Value::as_array) {
        for item in arr {
            if let Some(u) = item
                .get("proxy")
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
            {
                push_unique_url(&mut out, &mut seen, u);
            }
        }
    }
    out.into_iter().take(MAX_FETCH_CANDIDATES).collect()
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
                out.push(SourceFetchItem {
                    hint: proto,
                    url: url.to_owned(),
                    custom_id: None,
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

async fn lookup_countries(
    client: &reqwest::Client,
    state_dir: &Path,
    hosts: Vec<String>,
    cancel: &AtomicBool,
    update_progress: bool,
) -> usize {
    let dir = gen_data_dir(state_dir);
    let file = dir.join("ip_country.json");
    let mut cache_map = read_json_file(&file)
        .as_object()
        .cloned()
        .unwrap_or_default();
    let pending: Vec<String> = {
        let mut seen = HashSet::new();
        hosts
            .into_iter()
            .filter(|h| !h.is_empty() && !cache_map.contains_key(h) && seen.insert(h.clone()))
            .collect()
    };
    if update_progress
        && let Ok(mut g) = jobs().lock()
        && let Some(job) = g.get_mut(state_dir)
    {
        job.total = pending.len();
        job.done = 0;
        job.verified = 0;
        job.failed = 0;
    }
    let mut resolved = 0usize;
    let mut done = 0usize;
    for chunk in pending.chunks(100) {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let body = json!(chunk);
        let resp = client
            .post("http://ip-api.com/batch?fields=query,countryCode")
            .json(&body)
            .timeout(Duration::from_secs(10))
            .send()
            .await;
        done += chunk.len();
        if let Ok(r) = resp
            && r.status().is_success()
            && let Ok(text) = r.text().await
        {
            for (q, cc) in parse_ip_api_batch(&text) {
                cache_map.insert(q, json!(cc));
                resolved += 1;
            }
        }
        if update_progress
            && let Ok(mut g) = jobs().lock()
            && let Some(job) = g.get_mut(state_dir)
        {
            job.done = done;
            job.verified = resolved;
            job.failed = done.saturating_sub(resolved);
        }
    }
    if resolved > 0 {
        let _ = std::fs::create_dir_all(&dir);
        let val = Value::Object(cache_map.clone());
        let _ = std::fs::write(&file, serde_json::to_string(&val).unwrap_or_default());
        let _ = crate::storage::update_settings(state_dir, |s| {
            if let Some(zai) = s
                .as_object_mut()
                .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
                && let Some(pf) = zai
                    .entry("proxyFilter")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
            {
                pf.insert("countries".into(), val);
            }
            Ok::<_, ()>(())
        });
    }
    resolved
}

pub fn get_proxies(state: &StandaloneState) -> Response {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let dir = gen_data_dir(&state.backend.state_dir);
    let list = s
        .pointer("/zai/proxies")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let outcomes = s
        .pointer("/zai/proxyOutcomes")
        .and_then(Value::as_object);
    let pf = s
        .pointer("/zai/proxyFilter")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let mut used = read_ledger_urls(&dir.join("proxies_used.txt"));
    let mut bad = read_ledger_urls(&dir.join("proxies_bad.txt"));
    let mut dead_set: HashSet<String> = HashSet::new();
    if let Some(arr) = pf.get("usedProxies").and_then(Value::as_array) {
        for u in arr.iter().filter_map(Value::as_str) {
            used.insert(u.to_owned());
        }
    }
    if let Some(arr) = pf.get("badProxies").and_then(Value::as_array) {
        for u in arr.iter().filter_map(Value::as_str) {
            bad.insert(u.to_owned());
        }
    }
    if let Some(map) = outcomes {
        for (u, v) in map {
            match v.as_str() {
                Some("used") => {
                    used.insert(u.clone());
                }
                Some("bad") => {
                    bad.insert(u.clone());
                }
                Some("dead") => {
                    dead_set.insert(u.clone());
                }
                _ => {}
            }
        }
    }
    let dead_cache = read_json_file(&dir.join("dead_cache.json"));
    let dead_file_count = dead_cache
        .get("ep")
        .and_then(Value::as_object)
        .map_or(0, |m| m.len())
        + dead_cache
            .get("px")
            .and_then(Value::as_object)
            .map_or(0, |m| m.len());
    let dead_cfg_count = pf
        .get("deadCache")
        .and_then(Value::as_object)
        .map_or(0, |m| m.len());
    let dead_count = dead_set.len() + dead_file_count + dead_cfg_count;

    let countries_file = read_json_file(&dir.join("ip_country.json"));
    let mut country_set: BTreeSet<String> = BTreeSet::new();
    if let Some(m) = countries_file.as_object() {
        for v in m.values().filter_map(Value::as_str) {
            let c = v.trim().to_ascii_uppercase();
            if !c.is_empty() {
                country_set.insert(c);
            }
        }
    }
    if let Some(m) = pf.get("countries").and_then(Value::as_object) {
        for v in m.values().filter_map(Value::as_str) {
            let c = v.trim().to_ascii_uppercase();
            if !c.is_empty() {
                country_set.insert(c);
            }
        }
    }
    if let Some(arr) = list.as_array() {
        for p in arr {
            if let Some(c) = p.get("country").and_then(Value::as_str) {
                let cc = c.trim().to_ascii_uppercase();
                if !cc.is_empty() {
                    country_set.insert(cc);
                }
            }
        }
    }
    let pool_file = read_json_file(&dir.join("pool.json"));
    let pool_verified = pool_file.as_object().map_or(0, |m| {
        m.values()
            .filter(|p| {
                p.get("last_ok").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    && p.get("last_result").and_then(Value::as_str).unwrap_or("ok") == "ok"
            })
            .count()
    });
    let verified_count = list
        .as_array()
        .map_or(0, Vec::len)
        .max(pool_verified);
    let preset = pf
        .get("preset")
        .or_else(|| s.pointer("/zai/proxyPreset"))
        .and_then(Value::as_str)
        .unwrap_or("balanced")
        .to_owned();
    let job = jobs()
        .lock()
        .ok()
        .and_then(|g| g.get(&state.backend.state_dir).cloned())
        .unwrap_or_default();
    let mut config = pf;
    if let Some(o) = config.as_object_mut() {
        o.entry("preset").or_insert_with(|| json!(preset));
    }
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "proxies": list,
            "verifiedCount": verified_count,
            "usedCount": used.len(),
            "badCount": bad.len(),
            "deadCount": dead_count,
            "countryCount": country_set.len(),
            "verifyJob": job.to_json(),
            "config": config,
        }),
    )
}

/// Clears ONLY the requested proxy ledger (`used` | `bad` | `dead` | `all`), never wiping `settings.zai.proxies`.
pub fn clear_proxies(state_dir: &Path, which: &str) -> Response {
    let target = match which {
        "used" | "bad" | "dead" | "all" => which,
        _ => "all",
    };
    let dir = gen_data_dir(state_dir);
    if target == "used" || target == "all" {
        let _ = std::fs::remove_file(dir.join("proxies_used.txt"));
    }
    if target == "bad" || target == "all" {
        let _ = std::fs::remove_file(dir.join("proxies_bad.txt"));
    }
    if target == "dead" || target == "all" {
        let _ = std::fs::remove_file(dir.join("dead_cache.json"));
    }
    let res = crate::storage::update_settings(state_dir, |s| {
        if let Some(zai) = s
            .as_object_mut()
            .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
        {
            if let Some(outcomes) = zai.get_mut("proxyOutcomes").and_then(Value::as_object_mut) {
                outcomes.retain(|_, v| {
                    let st = v.as_str().unwrap_or("");
                    match target {
                        "used" => st != "used",
                        "bad" => st != "bad",
                        "dead" => st != "dead",
                        _ => false,
                    }
                });
            }
            if let Some(pf) = zai.get_mut("proxyFilter").and_then(Value::as_object_mut) {
                if target == "used" || target == "all" {
                    pf.insert("usedProxies".into(), json!([]));
                }
                if target == "bad" || target == "all" {
                    pf.insert("badProxies".into(), json!([]));
                }
                if target == "dead" || target == "all" {
                    pf.insert("deadCache".into(), json!({}));
                }
            }
        }
        Ok::<_, ()>(())
    });
    if res.is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "ok": false, "error": "save_failed" }),
        );
    }
    super::direct::json_response(StatusCode::OK, json!({ "ok": true, "which": target }))
}

pub fn stop_verify(state_dir: &Path) -> Response {
    let job_json = if let Ok(mut g) = jobs().lock() {
        let entry = g.entry(state_dir.to_path_buf()).or_default();
        entry.cancel.store(true, Ordering::SeqCst);
        entry.running = false;
        entry.finished_at = now_ms();
        entry.to_json()
    } else {
        VerifyJob::default().to_json()
    };
    super::direct::json_response(
        StatusCode::OK,
        json!({ "ok": true, "running": false, "verifyJob": job_json }),
    )
}

pub async fn start_verify(state: &StandaloneState, val: &Value) -> Response {
    let key = state.backend.state_dir.clone();
    if let Ok(g) = jobs().lock()
        && let Some(cur) = g.get(&key)
        && cur.running
    {
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "ok": true, "running": true, "verifyJob": cur.to_json() }),
        );
    }
    let settings = crate::storage::load_settings(&key).unwrap_or(json!({}));
    if let Some(p) = val
        .get("preset")
        .and_then(Value::as_str)
        .filter(|p| matches!(*p, "balanced" | "thorough" | "fast"))
        .map(str::to_owned)
    {
        let _ = crate::storage::update_settings(&key, |s| {
            if let Some(zai) = s
                .as_object_mut()
                .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            {
                zai.insert("proxyPreset".into(), json!(p));
                if let Some(o) = zai
                    .entry("proxyFilter")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                {
                    o.insert("preset".into(), json!(p));
                }
            }
            Ok::<_, ()>(())
        });
    }
    let action = val
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("verify")
        .to_owned();
    let target = val
        .get("target")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://chat.z.ai/api/v1/auths/")
        .to_owned();
    let timeout_ms = val
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(6_000)
        .clamp(1_000, 30_000);
    let explicit_arr = val.get("urls").and_then(Value::as_array);
    let dir = gen_data_dir(&key);
    let pool_doc_init = read_json_file(&dir.join("pool.json"));
    let shared_pool = state.proxies.list();
    let initial_urls =
        collect_verify_urls(&settings, &shared_pool, &pool_doc_init, &action, explicit_arr);
    let sync_small = explicit_arr.is_some() && initial_urls.len() <= 10 && action == "verify";
    let total_urls = initial_urls.len();
    let cancel = Arc::new(AtomicBool::new(false));
    let job_snap = {
        let mut g = jobs().lock().unwrap_or_else(|e| e.into_inner());
        let job = VerifyJob {
            running: true,
            total: total_urls,
            done: 0,
            verified: 0,
            failed: 0,
            started_at: now_ms(),
            finished_at: 0,
            error: String::new(),
            cancel: cancel.clone(),
        };
        let snap = job.to_json();
        g.insert(key.clone(), job);
        snap
    };

    let client = state.backend.client.clone();
    let run_verify = async move {
        if action == "countries" {
            let mut hosts = Vec::new();
            for u in &initial_urls {
                if let Some(h) = host_of_url(u) {
                    hosts.push(h);
                }
            }
            let resolved = lookup_countries(&client, &key, hosts, &cancel, true).await;
            let final_job = jobs()
                .lock()
                .ok()
                .and_then(|mut g| {
                    let j = g.get_mut(&key)?;
                    j.running = false;
                    j.finished_at = now_ms();
                    Some(j.to_json())
                })
                .unwrap_or_default();
            return (resolved, 0usize, 0usize, final_job);
        }

        let mut urls = initial_urls;
        if action == "all" {
            let sources = collect_source_items(&settings);
            let (downloaded, _, _) = native_proxy_parser::download_sources(
                &client,
                sources,
                MAX_FETCH_CANDIDATES,
                cancel.clone(),
                |_, _, _| {},
            )
            .await;
            let mut seen: HashSet<String> = urls.iter().cloned().collect();
            for c in downloaded {
                if urls.len() >= MAX_FETCH_CANDIDATES {
                    break;
                }
                if seen.insert(c.proxy.clone()) {
                    urls.push(c.proxy);
                }
            }
            if let Ok(mut g) = jobs().lock()
                && let Some(job) = g.get_mut(&key)
            {
                job.total = urls.len();
            }
        }

        let mut pool_doc = read_json_file(&dir.join("pool.json"));
        if !pool_doc.is_object() {
            pool_doc = json!({});
        }
        let sem = Arc::new(Semaphore::new(VERIFY_CONCURRENCY));
        let results = Arc::new(tokio::sync::Mutex::new(Vec::<(String, &'static str, u16, u64, u64)>::new()));
        let mut handles = Vec::with_capacity(urls.len());
        for proxy_url in urls {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let client_c = client.clone();
            let target_c = target.clone();
            let cancel_c = cancel.clone();
            let key_c = key.clone();
            let res_c = results.clone();
            handles.push(tokio::spawn(async move {
                let _p = permit;
                if cancel_c.load(Ordering::SeqCst) {
                    return;
                }
                let (kind, st, ms) = if super::proxy_pool::validate_proxy_url(&proxy_url).is_err() {
                    ("bad", 0, 0)
                } else {
                    let exit = super::compatible_exit::Exit::Proxy {
                        url: proxy_url.clone(),
                    };
                    let started = Instant::now();
                    let resp = match super::native_exit_resolver::reqwest_client_for_exit(
                        &client_c, &exit,
                    ) {
                        Ok(c) => c
                            .get(&target_c)
                            .timeout(Duration::from_millis(timeout_ms))
                            .send()
                            .await
                            .map(|r| r.status().as_u16())
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e),
                    };
                    let elapsed = started.elapsed().as_millis() as u64;
                    match resp {
                        Ok(s) if s < 500 => ("ok", s, elapsed),
                        Ok(s) => ("bad", s, elapsed),
                        Err(_) => ("dead", 0, elapsed),
                    }
                };
                let ts = now_ms();
                res_c.lock().await.push((proxy_url, kind, st, ms, ts));
                if let Ok(mut g) = jobs().lock()
                    && let Some(job) = g.get_mut(&key_c)
                {
                    job.done += 1;
                    if kind == "ok" {
                        job.verified += 1;
                    } else {
                        job.failed += 1;
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.await;
        }
        let all_res = std::mem::take(&mut *results.lock().await);
        let mut verified = 0usize;
        let mut bad = 0usize;
        let mut dead = 0usize;
        let mut outcomes = serde_json::Map::new();
        let mut verified_rows: Vec<Value> = Vec::new();
        let mut verified_hosts = Vec::new();
        for (proxy_url, kind, st, ms, ts) in all_res {
            let ts_sec = ts as f64 / 1000.0;
            match kind {
                "ok" => {
                    verified += 1;
                    if let Some(h) = host_of_url(&proxy_url) {
                        verified_hosts.push(h);
                    }
                    verified_rows.push(json!({
                        "url": proxy_url,
                        "status": st,
                        "latencyMs": ms,
                        "verifiedAt": ts,
                    }));
                    if let Some(m) = pool_doc.as_object_mut() {
                        m.insert(
                            proxy_url,
                            json!({
                                "last_ok": ts_sec,
                                "last_check": ts_sec,
                                "last_result": "ok",
                                "fails": 0,
                                "latency_ms": ms,
                            }),
                        );
                    }
                }
                "bad" => {
                    bad += 1;
                    outcomes.insert(proxy_url.clone(), json!("bad"));
                    if action == "recheck"
                        && let Some(m) = pool_doc.as_object_mut()
                        && let Some(e) = m.get_mut(&proxy_url).and_then(Value::as_object_mut)
                    {
                        e.insert("last_check".into(), json!(ts_sec));
                        e.insert("last_result".into(), json!("fail"));
                        let f = e.get("fails").and_then(Value::as_u64).unwrap_or(0) + 1;
                        e.insert("fails".into(), json!(f));
                    }
                }
                _ => {
                    dead += 1;
                    outcomes.insert(proxy_url.clone(), json!("dead"));
                    if action == "recheck"
                        && let Some(m) = pool_doc.as_object_mut()
                        && let Some(e) = m.get_mut(&proxy_url).and_then(Value::as_object_mut)
                    {
                        e.insert("last_check".into(), json!(ts_sec));
                        e.insert("last_result".into(), json!("fail"));
                        let f = e.get("fails").and_then(Value::as_u64).unwrap_or(0) + 1;
                        e.insert("fails".into(), json!(f));
                    }
                }
            }
        }
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(
            dir.join("pool.json"),
            serde_json::to_string(&pool_doc).unwrap_or_default(),
        );
        if !outcomes.is_empty() || !verified_rows.is_empty() {
            let _ = crate::storage::update_settings(&key, |s| {
                if let Some(zai) = s
                    .as_object_mut()
                    .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
                {
                    let entry = zai.entry("proxyOutcomes").or_insert_with(|| json!({}));
                    if !entry.is_object() {
                        *entry = json!({});
                    }
                    if let Some(map) = entry.as_object_mut() {
                        for (k, v) in &outcomes {
                            map.insert(k.clone(), v.clone());
                        }
                    }
                    if !verified_rows.is_empty() {
                        let list = zai.entry("proxies").or_insert_with(|| json!([]));
                        if !list.is_array() {
                            *list = json!([]);
                        }
                        if let Some(arr) = list.as_array_mut() {
                            for vr in &verified_rows {
                                let u = vr.get("url").and_then(Value::as_str).unwrap_or("");
                                if let Some(pos) = arr.iter().position(|x| {
                                    x.get("url")
                                        .and_then(Value::as_str)
                                        .or_else(|| x.as_str())
                                        == Some(u)
                                }) {
                                    arr[pos] = vr.clone();
                                } else {
                                    arr.push(vr.clone());
                                }
                            }
                        }
                    }
                }
                Ok::<_, ()>(())
            });
        }
        if !verified_hosts.is_empty() && !cancel.load(Ordering::SeqCst) {
            let _ = lookup_countries(&client, &key, verified_hosts, &cancel, false).await;
        }
        let final_job = jobs()
            .lock()
            .ok()
            .and_then(|mut g| {
                let job = g.get_mut(&key)?;
                job.running = false;
                job.finished_at = now_ms();
                Some(job.to_json())
            })
            .unwrap_or_default();
        (verified, bad, dead, final_job)
    };
    if sync_small {
        let (verified, bad, dead, final_job) = run_verify.await;
        return super::direct::json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "running": false,
                "tested": total_urls,
                "verified": verified,
                "bad": bad,
                "dead": dead,
                "verifyJob": final_job,
            }),
        );
    }
    tokio::spawn(run_verify);
    super::direct::json_response(
        StatusCode::OK,
        json!({ "ok": true, "running": true, "verifyJob": job_snap }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ip_api_batch_and_collects_shared_pool_urls() {
        let parsed = parse_ip_api_batch(
            r#"[{"query":"1.1.1.1","countryCode":"au"},{"query":"","countryCode":"US"},{"query":"8.8.8.8","countryCode":"US"}]"#,
        );
        assert_eq!(
            parsed,
            vec![("1.1.1.1".to_owned(), "AU".to_owned()), ("8.8.8.8".to_owned(), "US".to_owned())]
        );
        let shared = vec![super::super::proxy_pool::ProxyEntry::new(
            "px1".into(),
            "socks5://2.2.2.2:1080".into(),
            1,
        )];
        let settings = json!({ "zai": { "proxies": [{ "url": "http://3.3.3.3:8080" }] } });
        let urls = collect_verify_urls(&settings, &shared, &json!({}), "verify", None);
        assert_eq!(urls, vec!["socks5://2.2.2.2:1080", "http://3.3.3.3:8080"]);
    }

    #[tokio::test]
    async fn clear_proxies_honors_which_without_wiping_proxies_list() {
        let dir = tempfile::tempdir().unwrap();
        crate::storage::prepare(dir.path()).await.unwrap();
        crate::storage::save_settings(
            dir.path(),
            json!({
                "enabled": true,
                "routeId": "direct",
                "strategy": "single",
                "providers": [],
                "routes": [{ "id": "direct", "name": "Direct", "kind": "direct", "enabled": true }],
                "keys": [],
                "zai": {
                    "proxies": [{ "url": "http://1.2.3.4:8080", "country": "US" }],
                    "proxyOutcomes": {
                        "http://u:1": "used",
                        "http://b:1": "bad",
                        "http://d:1": "dead"
                    },
                    "proxyFilter": {
                        "usedProxies": ["http://u:1"],
                        "badProxies": ["http://b:1"],
                        "deadCache": { "d": 1 }
                    }
                }
            }),
        )
        .unwrap();
        let resp = clear_proxies(dir.path(), "used");
        assert_eq!(resp.status(), StatusCode::OK);
        let s = crate::storage::load_settings(dir.path()).unwrap();
        assert_eq!(s["zai"]["proxies"].as_array().unwrap().len(), 1);
        assert!(s["zai"]["proxyOutcomes"].get("http://u:1").is_none());
        assert_eq!(s["zai"]["proxyOutcomes"]["http://b:1"], "bad");
        assert_eq!(s["zai"]["proxyFilter"]["usedProxies"].as_array().unwrap().len(), 0);
        assert_eq!(s["zai"]["proxyFilter"]["badProxies"].as_array().unwrap().len(), 1);
    }
}
