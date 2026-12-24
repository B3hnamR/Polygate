//! Real route-test handler for `POST /admin/routes/test`, matching `src/route-test.tsx`
//! and `backend/transport.ts` (`testRoute`, `testGroup`).
//! Strictly isolates exits, tests every connected Psiphon/Surfshark region concurrently,
//! uses clean OpenCode/Kilo limit wording (never dumping marketing URLs), and persists
//! route `status` / `latency` back to `settings.routes`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_server::StandaloneState;
use axum::http::StatusCode;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn extract_error_detail(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(doc) = serde_json::from_str::<Value>(trimmed)
        && let Some(msg) = doc
            .get("error")
            .and_then(|e| e.get("message").or(Some(e)))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    {
        return msg.trim().chars().take(240).collect();
    }
    trimmed.chars().take(240).collect()
}

fn route_display_name(settings: &Value, route_id: &str) -> String {
    if route_id == "direct" {
        return "Direct connection".to_owned();
    }
    if route_id == "proxy-pool" {
        return "Proxy pool".to_owned();
    }
    settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        })
        .and_then(|r| r.get("name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or(route_id)
        .to_owned()
}

fn persist_route_result(
    state_dir: &std::path::Path,
    route_id: &str,
    ok: bool,
    status: u16,
    chat: &str,
    latency_ms: u64,
) {
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(r) = s
            .get_mut("routes")
            .and_then(Value::as_array_mut)
            .and_then(|arr| {
                arr.iter_mut()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
            })
            .and_then(Value::as_object_mut)
        {
            let healthy = ok && status < 400 && chat == "ok";
            let label = if healthy {
                "healthy".to_owned()
            } else if chat == "used-up" {
                "used-up".to_owned()
            } else if chat == "limited" {
                "limited".to_owned()
            } else if chat == "refused" {
                "refused".to_owned()
            } else if status == 0 || status == 502 {
                "unreachable".to_owned()
            } else {
                format!("HTTP {status}")
            };
            r.insert("status".into(), json!(label));
            r.insert("latency".into(), json!(latency_ms));
            if healthy {
                r.insert("failures".into(), json!(0));
                r.insert("opened".into(), json!(0));
                r.remove("cooldownUntil");
            }
        }
        Ok::<_, ()>(())
    });
}

#[allow(clippy::too_many_arguments)]
async fn probe_single_exit(
    state: &StandaloneState,
    exit: Exit,
    route_name: &str,
    prov_id: &str,
    prov_kind: &str,
    prov_name: &str,
    prov_base: &str,
    prov_key: Option<&str>,
    now: u64,
) -> Value {
    let started = Instant::now();
    if matches!(prov_kind, "free" | "opencode") {
        let model = state
            .models
            .usable_for_providers(&[prov_id], now as f64)
            .into_iter()
            .next()
            .map(|m| m.upstream_id)
            .or_else(|| state.providers.opencode.active_free_models().into_iter().next())
            .unwrap_or_else(|| "big-pickle".to_owned());
        let probe_body = json!({
            "model": model,
            "messages": [{ "role": "user", "content": "ping" }],
            "max_tokens": 8,
            "stream": false,
        });
        return match state
            .providers
            .opencode
            .send_chat(exit, "cli", "polygate", BTreeMap::new(), probe_body, now)
            .await
        {
            Ok((resp, _, _)) => {
                let status = resp.status().as_u16();
                let ms = started.elapsed().as_millis() as u64;
                let (ok, chat, summary) = match status {
                    200..=299 => (
                        true,
                        "ok",
                        format!("{route_name}: connected, and {model} answered a small OpenCode Free chat request."),
                    ),
                    429 => (
                        true,
                        "used-up",
                        format!("{route_name}: connected, but OpenCode returned a limit/access error (daily allowance reached on this exit; reset not guaranteed)."),
                    ),
                    401 | 403 | 426 => (
                        true,
                        "refused",
                        format!("{route_name}: connected, but OpenCode Free refused a chat request to {model} through it."),
                    ),
                    _ => (
                        status < 500,
                        "unknown",
                        format!("{route_name}: connected, but {model} returned HTTP {status}."),
                    ),
                };
                json!({
                    "ok": ok,
                    "status": status,
                    "latency": ms,
                    "latencyMs": ms,
                    "chat": chat,
                    "provider": prov_name,
                    "model": model,
                    "summary": summary,
                })
            }
            Err(st) => {
                let ms = started.elapsed().as_millis() as u64;
                let code = st.as_u16();
                json!({
                    "ok": false,
                    "status": code,
                    "latency": ms,
                    "latencyMs": ms,
                    "chat": "unknown",
                    "provider": prov_name,
                    "model": model,
                    "summary": format!("{route_name}: could not reach OpenCode Free (HTTP {code})."),
                })
            }
        };
    }

    let base = if prov_kind == "kilo" && prov_base.is_empty() {
        super::kilo_service::KILO_BASE
    } else {
        prov_base
    };
    if base.is_empty() {
        return json!({
            "ok": false,
            "status": 400,
            "latency": 0,
            "latencyMs": 0,
            "chat": "unknown",
            "provider": prov_name,
            "summary": format!("{route_name}: {prov_name} has no base URL configured."),
        });
    }
    let url = format!("{}/models", base.trim_end_matches('/'));
    let req = match super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::GET,
        &url,
    ) {
        Ok(mut b) => {
            if let Some(k) = prov_key.filter(|s| !s.is_empty()) {
                b = b.bearer_auth(k);
            }
            b.timeout(std::time::Duration::from_secs(12))
        }
        Err(e) => {
            return json!({
                "ok": false,
                "status": 502,
                "latency": 0,
                "latencyMs": 0,
                "chat": "unknown",
                "provider": prov_name,
                "summary": format!("{route_name}: could not connect ({e})."),
            });
        }
    };
    match req.send().await {
        Ok(resp) => {
            let st = resp.status().as_u16();
            let ok = st < 400;
            let body: Value = resp.json().await.unwrap_or(json!({}));
            if ok && prov_kind == "kilo" {
                let model = body
                    .get("data")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .filter_map(|m| m.get("id").and_then(Value::as_str))
                            .find(|id| id.contains(":free"))
                            .or_else(|| arr.first().and_then(|m| m.get("id").and_then(Value::as_str)))
                    })
                    .unwrap_or("openrouter/free")
                    .to_owned();
                let chat_url = format!("{}/chat/completions", base.trim_end_matches('/'));
                if let Ok(mut creq) = super::native_exit_resolver::request_for_exit(
                    &state.backend.client,
                    &exit,
                    reqwest::Method::POST,
                    &chat_url,
                ) {
                    if let Some(k) = prov_key.filter(|s| !s.is_empty()) {
                        creq = creq.bearer_auth(k);
                    }
                    let payload = json!({
                        "model": model,
                        "messages": [{ "role": "user", "content": "hi" }],
                        "max_tokens": 4,
                        "stream": false,
                    });
                    if let Ok(cresp) = creq
                        .json(&payload)
                        .timeout(std::time::Duration::from_secs(15))
                        .send()
                        .await
                    {
                        let cst = cresp.status().as_u16();
                        let ms = started.elapsed().as_millis() as u64;
                        let (chat, summary) = match cst {
                            200..=299 => ("ok", format!("{route_name}: connected, and {model} answered a small Kilo Free chat request.")),
                            429 => ("limited", format!("{route_name}: connected, but Kilo Free reached its limit for this address.")),
                            401 | 403 => ("refused", format!("{route_name}: connected, but Kilo Free refused a chat request through it (HTTP {cst}).")),
                            _ => ("unknown", format!("{route_name}: connected, but {model} answered HTTP {cst}.")),
                        };
                        return json!({
                            "ok": true,
                            "status": cst,
                            "latency": ms,
                            "latencyMs": ms,
                            "chat": chat,
                            "provider": prov_name,
                            "model": model,
                            "summary": summary,
                        });
                    }
                }
            }
            let ms = started.elapsed().as_millis() as u64;
            json!({
                "ok": ok,
                "status": st,
                "latency": ms,
                "latencyMs": ms,
                "chat": if ok { "ok" } else { "unknown" },
                "provider": prov_name,
                "summary": if ok {
                    format!("{route_name}: connected, and {prov_name} answered HTTP {st}.")
                } else {
                    format!("{route_name}: reached, but {prov_name} answered HTTP {st}.")
                },
            })
        }
        Err(e) => {
            let ms = started.elapsed().as_millis() as u64;
            json!({
                "ok": false,
                "status": 502,
                "latency": ms,
                "latencyMs": ms,
                "chat": "unknown",
                "provider": prov_name,
                "summary": format!("{route_name}: could not connect to {prov_name} ({e})."),
            })
        }
    }
}

pub async fn handle(state: &StandaloneState, val: &Value) -> (StatusCode, Value) {
    if let Some(target) = val.get("url").and_then(Value::as_str) {
        let parsed = match url::Url::parse(target) {
            Ok(u) if matches!(u.scheme(), "http" | "https") => u,
            _ => return (StatusCode::BAD_REQUEST, json!({ "error": "invalid_url" })),
        };
        let started = Instant::now();
        return match state
            .backend
            .client
            .get(parsed)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
        {
            Ok(resp) => {
                let st = resp.status().as_u16();
                let ms = started.elapsed().as_millis() as u64;
                let ok = st < 400;
                (
                    StatusCode::OK,
                    json!({
                        "ok": ok,
                        "status": st,
                        "latency": ms,
                        "latencyMs": ms,
                        "chat": if ok { "ok" } else { "unknown" },
                        "summary": if ok {
                            format!("Reachable (HTTP {st}).")
                        } else {
                            format!("Target answered HTTP {st}.")
                        },
                    }),
                )
            }
            Err(e) => {
                let ms = started.elapsed().as_millis() as u64;
                let msg = e.to_string();
                (
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "status": 0,
                        "latency": ms,
                        "latencyMs": ms,
                        "chat": "unknown",
                        "error": msg,
                        "summary": format!("Could not connect: {msg}."),
                    }),
                )
            }
        };
    }

    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let route_id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("direct");
    let route_name = route_display_name(&settings, route_id);
    let route_obj = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(route_id)));
    let route_url = route_obj
        .and_then(|r| r.get("url").and_then(Value::as_str))
        .unwrap_or("");
    let route_only = route_obj
        .and_then(|r| r.get("only").and_then(Value::as_str))
        .filter(|s| !s.is_empty());

    let req_pid = val
        .get("providerId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let prov_cfg = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            if let Some(pid) = req_pid {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
            } else {
                arr.iter()
                    .find(|p| {
                        p.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                            && matches!(p.get("kind").and_then(Value::as_str), Some("free" | "opencode"))
                    })
                    .or_else(|| {
                        arr.iter()
                            .find(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                    })
            }
        });
    let prov_id = prov_cfg
        .and_then(|p| p.get("id").and_then(Value::as_str))
        .or(req_pid)
        .unwrap_or("opencode");
    let prov_kind = prov_cfg
        .and_then(|p| p.get("kind").and_then(Value::as_str))
        .unwrap_or(prov_id);
    if let Some(only) = route_only
        && only != prov_kind
    {
        return (
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "route_provider_mismatch" }),
        );
    }
    let prov_name = prov_cfg
        .and_then(|p| p.get("name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or(if matches!(prov_kind, "free" | "opencode") {
            "OpenCode Free"
        } else {
            prov_id
        });
    let prov_base = prov_cfg
        .and_then(|p| p.get("baseUrl").and_then(Value::as_str))
        .unwrap_or("");
    let prov_key = prov_cfg.and_then(|p| p.get("apiKey").and_then(Value::as_str));
    let now = now_ms();

    let vpn_kind = if route_id == "psiphon" || route_url.starts_with("psiphon://") {
        Some("psiphon")
    } else if route_id == "surfshark" || route_url.starts_with("surfshark://") {
        Some("surfshark")
    } else {
        None
    };
    if let Some(vk) = vpn_kind {
        let rows = if vk == "psiphon" {
            super::native_psiphon::ready_regions_with_info()
        } else {
            super::native_surfshark::ready_regions_with_info()
        };
        if !rows.is_empty() {
            let futs = rows.into_iter().map(|(region, port, exit_ip)| {
                let rname = format!("{route_name} · {region}");
                let ex = Exit::Proxy {
                    url: format!("socks5h://127.0.0.1:{port}"),
                };
                async move {
                    let res = probe_single_exit(
                        state, ex, &rname, prov_id, prov_kind, prov_name, prov_base, prov_key, now,
                    )
                    .await;
                    json!({
                        "region": region,
                        "exitIp": exit_ip,
                        "ok": res["ok"],
                        "chat": res["chat"],
                        "status": res["status"],
                        "latency": res["latency"],
                        "summary": res["summary"],
                    })
                }
            });
            let regions = join_all(futs).await;
            for reg in &regions {
                let region_id = reg.get("region").and_then(Value::as_str).unwrap_or("");
                let ip = reg.get("exitIp").and_then(Value::as_str).unwrap_or("");
                if !ip.is_empty() || !region_id.is_empty() {
                    let chat = reg.get("chat").and_then(Value::as_str).unwrap_or("");
                    match chat {
                        "ok" => {
                            let scope = super::native_vpn_common::ExitScope::from_provider_kind(prov_kind);
                            if vk == "surfshark" {
                                super::native_surfshark::record_ok(&state.backend.state_dir, region_id, scope);
                            } else {
                                super::native_psiphon::record_ok(&state.backend.state_dir, region_id, scope);
                            }
                            if !ip.is_empty() {
                                super::native_vpn_common::clear_ip_marks(
                                    &state.backend.state_dir,
                                    vk,
                                    ip,
                                );
                            }
                        }
                        "used-up" => {
                            if vk == "surfshark" {
                                super::native_surfshark::record_spent(
                                    &state.backend.state_dir,
                                    &settings,
                                    region_id,
                                    super::native_vpn_common::ExitScope::OpenCode,
                                    6 * 3_600_000,
                                    now,
                                );
                            } else {
                                super::native_psiphon::record_spent(
                                    &state.backend.state_dir,
                                    &settings,
                                    region_id,
                                    super::native_vpn_common::ExitScope::OpenCode,
                                    6 * 3_600_000,
                                    now,
                                );
                            }
                        }
                        "limited" => {
                            if vk == "surfshark" {
                                super::native_surfshark::record_spent(
                                    &state.backend.state_dir,
                                    &settings,
                                    region_id,
                                    super::native_vpn_common::ExitScope::Kilo,
                                    3_600_000,
                                    now,
                                );
                            } else {
                                super::native_psiphon::record_spent(
                                    &state.backend.state_dir,
                                    &settings,
                                    region_id,
                                    super::native_vpn_common::ExitScope::Kilo,
                                    3_600_000,
                                    now,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            let total = regions.len();
            let ok_cnt = regions.iter().filter(|r| r["chat"] == "ok").count();
            let used_cnt = regions.iter().filter(|r| r["chat"] == "used-up").count();
            let lim_cnt = regions.iter().filter(|r| r["chat"] == "limited").count();
            let ref_cnt = regions.iter().filter(|r| r["chat"] == "refused").count();
            let any_ok = regions.iter().any(|r| r["ok"] == true);
            let agg_chat = if ok_cnt > 0 {
                "ok"
            } else if used_cnt > 0 {
                "used-up"
            } else if lim_cnt > 0 {
                "limited"
            } else if ref_cnt > 0 {
                "refused"
            } else {
                "unknown"
            };
            let best_ms = regions
                .iter()
                .filter_map(|r| r["latency"].as_u64())
                .min()
                .unwrap_or(0);
            let agg_status = regions
                .iter()
                .find(|r| r["chat"] == agg_chat)
                .and_then(|r| r["status"].as_u64())
                .unwrap_or(if any_ok { 200 } else { 502 }) as u16;
            let summary = if ok_cnt > 0 {
                format!("{route_name}: {ok_cnt}/{total} locations answered.")
            } else if used_cnt > 0 {
                format!("{route_name}: {used_cnt}/{total} locations used up today.")
            } else if lim_cnt > 0 {
                format!("{route_name}: {lim_cnt}/{total} locations hit Kilo's free limit.")
            } else {
                format!("{route_name}: tested {total} location(s); none answered.")
            };
            persist_route_result(
                &state.backend.state_dir,
                route_id,
                any_ok,
                agg_status,
                agg_chat,
                best_ms,
            );
            return (
                StatusCode::OK,
                json!({
                    "ok": any_ok,
                    "status": agg_status,
                    "latency": best_ms,
                    "latencyMs": best_ms,
                    "chat": agg_chat,
                    "provider": prov_name,
                    "summary": summary,
                    "regions": regions,
                }),
            );
        }
    }

    let exit = match super::native_exit_resolver::resolve_exit(
        &settings,
        Some(route_id),
        &state.proxies,
        now,
    ) {
        Ok((_, e)) => e,
        Err(e) => {
            persist_route_result(&state.backend.state_dir, route_id, false, 502, "unknown", 0);
            return (
                StatusCode::OK,
                json!({
                    "ok": false,
                    "status": 502,
                    "latency": 0,
                    "latencyMs": 0,
                    "chat": "unknown",
                    "summary": format!("{route_name}: could not connect ({e})."),
                }),
            );
        }
    };
    let res = probe_single_exit(
        state, exit, &route_name, prov_id, prov_kind, prov_name, prov_base, prov_key, now,
    )
    .await;
    persist_route_result(
        &state.backend.state_dir,
        route_id,
        res["ok"].as_bool().unwrap_or(false),
        res["status"].as_u64().unwrap_or(0) as u16,
        res["chat"].as_str().unwrap_or("unknown"),
        res["latency"].as_u64().unwrap_or(0),
    );
    (StatusCode::OK, res)
}
