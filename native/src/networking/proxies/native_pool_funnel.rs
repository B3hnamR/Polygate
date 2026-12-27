//! Two-stage OpenCode proxy pool funnel (API catalog check + real model completion check)
//! and `proxy-pool` route attachment. Extracted from `native_proxy_scan.rs` to keep modules
//! under 1,000 lines. Ports `backend/pool.ts`.
use super::native_proxy_scan::{
    ApiScan, PoolJob, api_url, check_alive_one, job_cancel, job_snapshot, next_utc_midnight_ms,
    now_ms, read_pool_tuning, scan_state,
};
use super::native_server::StandaloneState;
use super::proxy_pool::{self, ProxyEntry};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

pub(super) fn classify_opencode_status(status: u16, text: &str) -> (&'static str, String) {
    if status < 400 {
        return ("ready", String::new());
    }
    let low = text.to_ascii_lowercase();
    if status == 429 && (low.contains("freeusagelimit") || low.contains("free usage limit")) {
        return (
            "exhausted",
            "The daily Free allowance of this exit address is used up".to_owned(),
        );
    }
    if status == 429 {
        return (
            "limited",
            "Reachable, but the upstream is rate limiting this IP".to_owned(),
        );
    }
    if status == 403
        || low.contains("abuse")
        || low.contains("unusual activity")
        || low.contains("ip.block")
        || low.contains("freeusage")
        || low.contains("freetier")
    {
        return ("blocked", "The upstream refused this IP".to_owned());
    }
    if status >= 500 {
        return ("bad", format!("HTTP {status}"));
    }
    ("unreachable", format!("HTTP {status}"))
}

fn find_free_test_model(
    state: &StandaloneState,
    settings: &Value,
    now: u64,
) -> Option<(Value, String, String)> {
    let prov = settings
        .get("providers")
        .and_then(Value::as_array)?
        .iter()
        .find(|p| {
            p.get("enabled").and_then(Value::as_bool) == Some(true)
                && p.get("kind").and_then(Value::as_str) == Some("free")
        })?;
    let pid = prov.get("id").and_then(Value::as_str)?;
    let model = state
        .models
        .usable_for_providers(&[pid], now as f64)
        .into_iter()
        .next()?;
    let base = prov
        .get("baseUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://opencode.ai/inference/v1")
        .trim_end_matches('/');
    let url = format!("{base}/chat/completions");
    Some((
        json!({
            "model": model.upstream_id,
            "messages": [{ "role": "user", "content": "Reply with OK." }],
            "max_tokens": 8,
            "stream": false,
        }),
        url,
        model.id,
    ))
}

/// Attaches/updates the `proxy-pool` route in settings when OpenCode finds ready proxies.
pub fn attach_pool_route(
    state_dir: &std::path::Path,
    urls: Option<&[String]>,
    total_count: usize,
    select: bool,
) -> Result<&'static str, &'static str> {
    let mode = if urls.is_some_and(|u| !u.is_empty()) {
        "selected"
    } else {
        "ready"
    };
    let pool_urls: Vec<String> = urls
        .filter(|u| !u.is_empty())
        .map(<[String]>::to_vec)
        .unwrap_or_default();
    let count = if mode == "selected" {
        pool_urls.len()
    } else {
        total_count
    };
    crate::storage::update_settings(state_dir, |s| {
        let root = s.as_object_mut().ok_or("corrupt_settings")?;
        let routes = root.entry("routes").or_insert_with(|| json!([]));
        if let Some(arr) = routes.as_array_mut() {
            let route_obj = json!({
                "id": "proxy-pool",
                "name": "Verified proxy pool",
                "kind": "proxy",
                "url": "pool://verified",
                "enabled": true,
                "models": [],
                "status": "connected",
                "poolUrls": pool_urls,
                "poolCount": count,
                "managed": true,
            });
            if let Some(old) = arr
                .iter_mut()
                .find(|r| r.get("id").and_then(Value::as_str) == Some("proxy-pool"))
            {
                *old = route_obj;
            } else {
                arr.push(route_obj);
            }
        }
        let pool_cfg = root.entry("pool").or_insert_with(|| json!({}));
        if let Some(po) = pool_cfg.as_object_mut() {
            po.insert("mode".into(), json!(mode));
        }
        let current = root
            .get("routeId")
            .and_then(Value::as_str)
            .unwrap_or("direct")
            .to_owned();
        if select {
            if current != "proxy-pool" {
                root.insert("previousRouteId".into(), json!(current));
            }
            root.insert("routeId".into(), json!("proxy-pool"));
        } else if current == "proxy-pool" {
            let prev = root
                .get("previousRouteId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && *id != "proxy-pool")
                .unwrap_or("direct")
                .to_owned();
            root.insert("routeId".into(), json!(prev));
        }
        Ok::<_, &'static str>(())
    })
    .map_err(|_| "save_failed")??;
    Ok(mode)
}

/// Backs `POST /admin/pool/find` ("Test alive pool" for OpenCode Free) and `POST /admin/pool/test`.
pub fn start_opencode_test(
    state: &StandaloneState,
    deep: bool,
    api_stage: bool,
    attach_select: Option<bool>,
    explicit_urls: Option<Vec<String>>,
) -> Value {
    let now = now_ms();
    if scan_state().lock().ok().is_some_and(|s| s.job.running) {
        return job_snapshot(state.proxies.ready_count(now));
    }
    let all = state.proxies.list();
    let list: Vec<ProxyEntry> = if let Some(ref picked) = explicit_urls {
        let set: HashSet<&str> = picked.iter().map(String::as_str).collect();
        all.into_iter()
            .filter(|e| {
                set.contains(e.url.as_str())
                    || set.contains(proxy_pool::mask_proxy_url(&e.url).as_str())
                    || set.contains(proxy_pool::bare_proxy_key(&e.url).as_str())
            })
            .collect()
    } else {
        all
    };
    if list.is_empty() {
        if let Ok(mut s) = scan_state().lock() {
            s.job = PoolJob {
                running: false,
                phase: "done".to_owned(),
                message: "The pool is empty. Scan or import proxies first.".to_owned(),
                finished_at: now,
                ..Default::default()
            };
        }
        return job_snapshot(0);
    }

    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let (gate_ms, timeout_sec, max_tested, concurrency, cfg_deep) = read_pool_tuning(&settings);
    let eff_deep = deep && cfg_deep;
    let staged = api_stage && explicit_urls.is_none();
    job_cancel().store(false, Ordering::SeqCst);
    let start_total = if staged {
        list.len()
    } else {
        list.len().min(max_tested)
    };
    if let Ok(mut s) = scan_state().lock() {
        s.job = PoolJob {
            running: true,
            phase: if staged { "api" } else { "quick" }.to_owned(),
            total: start_total,
            message: if staged {
                format!("Checking {} proxies against the OpenCode API…", list.len())
            } else {
                format!("Checking {start_total} proxies against the upstream…")
            },
            started_at: now,
            deep: eff_deep,
            ..Default::default()
        };
    }

    let st = state.clone();
    tokio::spawn(async move {
        let cancel = job_cancel();
        let target_api = api_url();
        let mut candidates = list.clone();
        if staged {
            if let Ok(mut s) = scan_state().lock() {
                s.api = ApiScan {
                    running: true,
                    at: now_ms(),
                    checked: 0,
                    passed: 0,
                    message: format!("Checking {} proxies against the OpenCode API…", list.len()),
                };
            }
            let sem = Arc::new(Semaphore::new(64));
            let passed_vec = Arc::new(tokio::sync::Mutex::new(Vec::<(ProxyEntry, u64)>::new()));
            let mut handles = Vec::with_capacity(list.len());
            for entry in list.clone() {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let permit = match sem.clone().acquire_owned().await {
                    Ok(p) => p,
                    Err(_) => break,
                };
                let st_c = st.clone();
                let url_c = target_api.clone();
                let passed_c = passed_vec.clone();
                handles.push(tokio::spawn(async move {
                    let _p = permit;
                    if job_cancel().load(Ordering::SeqCst) {
                        return;
                    }
                    let res = check_alive_one(
                        &st_c.backend.client,
                        &entry.url,
                        &url_c,
                        Duration::from_secs(timeout_sec),
                    )
                    .await;
                    let ts = now_ms();
                    if let Some((ms, _)) = res {
                        st_c.proxies.set_api_result(&entry.url, true, ms, ts);
                        if ms <= gate_ms {
                            passed_c.lock().await.push((entry, ms));
                        }
                    } else {
                        st_c.proxies.set_api_result(&entry.url, false, 0, ts);
                    }
                    if let Ok(mut s) = scan_state().lock() {
                        s.api.checked += 1;
                        s.job.done += 1;
                    }
                }));
            }
            for h in handles {
                let _ = h.await;
            }
            let mut passed = std::mem::take(&mut *passed_vec.lock().await);
            passed.sort_by_key(|(_, ms)| *ms);
            let passed_count = passed.len();
            candidates = passed.into_iter().map(|(e, _)| e).collect();
            if let Ok(mut s) = scan_state().lock() {
                s.api.running = false;
                s.api.passed = passed_count;
                s.api.at = now_ms();
                s.api.message = format!(
                    "{passed_count} of {} proxies reach the OpenCode API within {gate_ms} ms.",
                    list.len()
                );
            }
        } else {
            candidates.sort_by_key(|p| p.latency_ms.unwrap_or(u64::MAX));
        }

        candidates.truncate(max_tested);
        if cancel.load(Ordering::SeqCst) {
            let _ = st
                .proxies
                .save_to_file(&st.backend.state_dir.join("proxy-pool.json"));
            if let Ok(mut s) = scan_state().lock() {
                s.job.running = false;
                s.job.phase = "stopped".to_owned();
                s.job.finished_at = now_ms();
                s.job.message = "Stopped.".to_owned();
            }
            return;
        }

        let model_info = if eff_deep {
            find_free_test_model(&st, &settings, now_ms())
        } else {
            None
        };
        if let Ok(mut s) = scan_state().lock() {
            s.job.phase = if eff_deep { "deep" } else { "quick" }.to_owned();
            s.job.done = 0;
            s.job.total = candidates.len();
            s.job.failed = 0;
            s.job.message = if eff_deep {
                format!(
                    "Sending a real model request through {} proxies…",
                    candidates.len()
                )
            } else {
                format!("Checking {} proxies against the upstream…", candidates.len())
            };
        }

        let sem = Arc::new(Semaphore::new((concurrency / 2).max(1)));
        let mut handles = Vec::with_capacity(candidates.len());
        for entry in candidates.iter().cloned() {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let st_c = st.clone();
            let mi = model_info.clone();
            let api_c = target_api.clone();
            handles.push(tokio::spawn(async move {
                let _p = permit;
                if job_cancel().load(Ordering::SeqCst) {
                    return;
                }
                let ts = now_ms();
                let exit = super::compatible_exit::Exit::Proxy {
                    url: entry.url.clone(),
                };
                let ok_ready = if !eff_deep {
                    match check_alive_one(
                        &st_c.backend.client,
                        &entry.url,
                        &api_c,
                        Duration::from_secs(timeout_sec),
                    )
                    .await
                    {
                        Some((ms, _)) => {
                            let status = if cfg_deep { "reachable" } else { "ready" };
                            st_c.proxies
                                .set_health(&entry.url, status, ms, false, "", 0, 0, ts);
                            status == "ready"
                        }
                        None => {
                            st_c.proxies.set_health(
                                &entry.url,
                                "unreachable",
                                0,
                                false,
                                "No usable reply from the OpenCode API",
                                ts + 5 * 60_000,
                                0,
                                ts,
                            );
                            false
                        }
                    }
                } else if let Some((ref payload, ref chat_url, _)) = mi {
                    let started = Instant::now();
                    let resp = super::native_exit_resolver::reqwest_client_for_exit(
                        &st_c.backend.client,
                        &exit,
                    )
                    .ok()
                    .map(|c| {
                        c.post(chat_url)
                            .header(reqwest::header::AUTHORIZATION, "Bearer public")
                            .header(reqwest::header::USER_AGENT, "opencode/latest/2.1.4/cli")
                            .json(payload)
                            .timeout(Duration::from_secs(30))
                            .send()
                    });
                    match resp {
                        None => {
                            st_c.proxies.set_health(
                                &entry.url,
                                "unreachable",
                                0,
                                true,
                                "Failed to build proxy client",
                                ts + 5 * 60_000,
                                0,
                                ts,
                            );
                            false
                        }
                        Some(fut) => match fut.await {
                            Ok(r) => {
                                let status = r.status().as_u16();
                                let text = r.text().await.unwrap_or_default();
                                let ms = started.elapsed().as_millis() as u64;
                                let (st_name, err_msg) = classify_opencode_status(status, &text);
                                if st_name == "exhausted" {
                                    st_c.proxies.mark_exhausted_exit(
                                        &entry.url,
                                        next_utc_midnight_ms(ts),
                                        ts,
                                    );
                                    false
                                } else if st_name == "ready" {
                                    let has_choice = serde_json::from_str::<Value>(&text)
                                        .ok()
                                        .and_then(|v| {
                                            v.pointer("/choices/0/finish_reason")
                                                .and_then(Value::as_str)
                                                .map(|f| !f.is_empty())
                                        })
                                        .unwrap_or(false);
                                    if has_choice {
                                        st_c.proxies.set_health(
                                            &entry.url, "ready", ms, true, "", 0, 0, ts,
                                        );
                                        true
                                    } else {
                                        st_c.proxies.set_health(
                                            &entry.url,
                                            "bad",
                                            ms,
                                            true,
                                            "The model answer ended before it finished",
                                            ts + 5 * 60_000,
                                            0,
                                            ts,
                                        );
                                        false
                                    }
                                } else {
                                    st_c.proxies.set_health(
                                        &entry.url,
                                        st_name,
                                        ms,
                                        true,
                                        &err_msg,
                                        ts + 5 * 60_000,
                                        0,
                                        ts,
                                    );
                                    false
                                }
                            }
                            Err(e) => {
                                let msg: String = e.to_string().chars().take(160).collect();
                                st_c.proxies.set_health(
                                    &entry.url,
                                    "unreachable",
                                    0,
                                    true,
                                    &msg,
                                    ts + 5 * 60_000,
                                    0,
                                    ts,
                                );
                                false
                            }
                        },
                    }
                } else {
                    st_c.proxies.set_health(
                        &entry.url,
                        "reachable",
                        entry.latency_ms.unwrap_or(0),
                        false,
                        "No enabled OpenCode Free model is available for a deep test; other providers are not used.",
                        0,
                        0,
                        ts,
                    );
                    false
                };
                if let Ok(mut s) = scan_state().lock() {
                    s.job.done += 1;
                    if ok_ready {
                        s.job.ready += 1;
                    } else {
                        s.job.failed += 1;
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.await;
        }
        let _ = st
            .proxies
            .save_to_file(&st.backend.state_dir.join("proxy-pool.json"));
        let fin = now_ms();
        let ready_count = st
            .proxies
            .list()
            .iter()
            .filter(|p| proxy_pool::is_entry_usable(p, cfg_deep, fin))
            .count();
        let stopped = cancel.load(Ordering::SeqCst);
        let mut msg = if stopped {
            "Stopped.".to_owned()
        } else {
            format!(
                "{ready_count} of {} model-tested are ready.",
                candidates.len()
            )
        };
        if !stopped
            && ready_count > 0
            && let Some(sel) = attach_select
            && attach_pool_route(&st.backend.state_dir, None, st.proxies.total_count(), sel).is_ok()
        {
            msg.push_str(if sel {
                " Added to the pool and in use."
            } else {
                " Added to the pool as standby."
            });
        }
        if let Ok(mut s) = scan_state().lock() {
            s.job.running = false;
            s.job.phase = if stopped { "stopped" } else { "done" }.to_owned();
            s.job.ready = ready_count;
            s.job.finished_at = fin;
            s.job.message = msg;
        }
    });
    job_snapshot(state.proxies.ready_count(now))
}
