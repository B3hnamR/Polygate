//! Z.ai proxy filter state, background verification job with cancellation,
//! ledger clearing (`used`/`bad`/`dead`/`all`), and status reporting.
//! Mirrors `backend/providers/zai/proxies.ts` without wiping `settings.zai.proxies`.
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

pub fn get_proxies(state: &StandaloneState) -> Response {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let dir = gen_data_dir(&state.backend.state_dir);
    let list = s
        .get("zai")
        .and_then(|z| z.get("proxies"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let outcomes = s
        .get("zai")
        .and_then(|z| z.get("proxyOutcomes"))
        .and_then(Value::as_object);
    let pf = s
        .get("zai")
        .and_then(|z| z.get("proxyFilter"))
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
    let pool_verified = pool_file
        .as_object()
        .map_or(0, |m| {
            m.values()
                .filter(|p| p.get("last_ok").and_then(Value::as_f64).unwrap_or(0.0) > 0.0)
                .count()
        });
    let verified_count = list
        .as_array()
        .map_or(0, Vec::len)
        .max(pool_verified);
    let preset = pf
        .get("preset")
        .or_else(|| s.get("zai").and_then(|z| z.get("proxyPreset")))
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
    let preset_opt = val
        .get("preset")
        .and_then(Value::as_str)
        .filter(|p| matches!(*p, "balanced" | "thorough" | "fast"))
        .map(str::to_owned);
    if let Some(ref p) = preset_opt {
        let p_c = p.clone();
        let _ = crate::storage::update_settings(&key, |s| {
            if let Some(zai) = s
                .as_object_mut()
                .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            {
                zai.insert("proxyPreset".into(), json!(p_c));
                let pf = zai.entry("proxyFilter").or_insert_with(|| json!({}));
                if let Some(o) = pf.as_object_mut() {
                    o.insert("preset".into(), json!(p_c));
                }
            }
            Ok::<_, ()>(())
        });
    }
    let target = val
        .get("target")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://chat.z.ai/api/v1/auths/")
        .to_owned();
    let explicit_urls = val.get("urls").and_then(Value::as_array).is_some();
    let urls: Vec<String> = if let Some(arr) = val.get("urls").and_then(Value::as_array) {
        arr.iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .take(500)
            .collect()
    } else {
        let mut collected = Vec::new();
        if let Some(arr) = settings
            .get("zai")
            .and_then(|z| z.get("proxies"))
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(u) = item
                    .get("url")
                    .and_then(Value::as_str)
                    .or_else(|| item.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    collected.push(u.trim().to_owned());
                }
            }
        }
        if collected.is_empty()
            && let Some(arr) = settings.get("proxies").and_then(Value::as_array)
        {
            for item in arr {
                if let Some(u) = item
                    .get("proxy")
                    .or_else(|| item.get("url"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    collected.push(u.trim().to_owned());
                }
            }
        }
        collected.into_iter().take(500).collect()
    };
    let timeout_ms = val
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(6_000)
        .clamp(1_000, 30_000);
    let cancel = Arc::new(AtomicBool::new(false));
    let sync_small = explicit_urls && urls.len() <= 10;
    let total_urls = urls.len();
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
        let mut verified = 0usize;
        let mut bad = 0usize;
        let mut dead = 0usize;
        let mut outcomes = serde_json::Map::new();
        let mut verified_rows: Vec<Value> = Vec::new();
        let dir = gen_data_dir(&key);
        let mut pool_doc = read_json_file(&dir.join("pool.json"));
        if !pool_doc.is_object() {
            pool_doc = json!({});
        }
        for proxy_url in urls {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            if super::proxy_pool::validate_proxy_url(&proxy_url).is_err() {
                bad += 1;
                outcomes.insert(proxy_url, json!("bad"));
            } else {
                let exit = super::compatible_exit::Exit::Proxy {
                    url: proxy_url.clone(),
                };
                let started = Instant::now();
                let res = match super::native_exit_resolver::reqwest_client_for_exit(&client, &exit)
                {
                    Ok(c) => c
                        .get(&target)
                        .timeout(Duration::from_millis(timeout_ms))
                        .send()
                        .await
                        .map(|r| r.status().as_u16())
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                let ms = started.elapsed().as_millis() as u64;
                let ts = now_ms();
                match res {
                    Ok(st) if st < 500 => {
                        verified += 1;
                        verified_rows.push(json!({
                            "url": proxy_url,
                            "status": st,
                            "latencyMs": ms,
                            "verifiedAt": ts,
                        }));
                        if let Some(m) = pool_doc.as_object_mut() {
                            m.insert(
                                proxy_url.clone(),
                                json!({
                                    "url": proxy_url,
                                    "last_ok": ts as f64 / 1000.0,
                                    "last_check": ts as f64 / 1000.0,
                                    "last_result": "ok",
                                    "fails": 0,
                                    "latency_ms": ms,
                                }),
                            );
                        }
                    }
                    Ok(_) => {
                        bad += 1;
                        outcomes.insert(proxy_url, json!("bad"));
                    }
                    Err(_) => {
                        dead += 1;
                        outcomes.insert(proxy_url, json!("dead"));
                    }
                }
            }
            if let Ok(mut g) = jobs().lock()
                && let Some(job) = g.get_mut(&key)
            {
                job.done = verified + bad + dead;
                job.verified = verified;
                job.failed = bad + dead;
            }
        }
        if let Some(parent) = dir.join("pool.json").parent() {
            let _ = std::fs::create_dir_all(parent);
        }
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
        let final_job = if let Ok(mut g) = jobs().lock()
            && let Some(job) = g.get_mut(&key)
        {
            job.running = false;
            job.finished_at = now_ms();
            job.to_json()
        } else {
            VerifyJob::default().to_json()
        };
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
