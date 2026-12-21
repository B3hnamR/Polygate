//! Real route-test handler for `POST /admin/routes/test`, matching `src/route-test.tsx`.
//! Resolves the requested route exit (strictly no Direct fallback), probes the chosen
//! provider through that exit, and always returns `{ ok, status, latency, latencyMs, chat, summary }`.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use axum::http::StatusCode;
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

pub async fn handle(state: &StandaloneState, val: &Value) -> (StatusCode, Value) {
    // Explicit URL probe mode (used by direct diagnostics & loopback tests).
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
    let now = now_ms();
    let exit = match super::native_exit_resolver::resolve_exit(
        &settings,
        Some(route_id),
        &state.proxies,
        now,
    ) {
        Ok((_, e)) => e,
        Err(e) => {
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
                            && matches!(
                                p.get("kind").and_then(Value::as_str),
                                Some("free" | "opencode")
                            )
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

    let started = Instant::now();
    if matches!(prov_kind, "free" | "opencode") {
        let model = state
            .models
            .usable_for_providers(&[prov_id], now as f64)
            .into_iter()
            .next()
            .map(|m| m.upstream_id)
            .or_else(|| {
                state
                    .providers
                    .opencode
                    .active_free_models()
                    .into_iter()
                    .next()
            })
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
                let body = axum::body::to_bytes(resp.into_body(), 16 * 1024)
                    .await
                    .unwrap_or_default();
                let detail = extract_error_detail(&String::from_utf8_lossy(&body));
                let (ok, chat, summary) = match status {
                    200..=299 => (
                        true,
                        "ok",
                        format!(
                            "{route_name}: connected, and {model} answered a small OpenCode Free chat request."
                        ),
                    ),
                    429 => (
                        true,
                        "used-up",
                        if detail.is_empty() {
                            format!(
                                "{route_name}: connected, but OpenCode returned HTTP 429 (limit reached on {model})."
                            )
                        } else {
                            format!(
                                "{route_name}: connected, but OpenCode returned HTTP 429: {detail}"
                            )
                        },
                    ),
                    401 | 403 | 426 => (
                        true,
                        "refused",
                        if detail.is_empty() {
                            format!(
                                "{route_name}: connected, but OpenCode Free refused a chat request to {model} (HTTP {status})."
                            )
                        } else {
                            format!(
                                "{route_name}: connected, but OpenCode Free refused {model} (HTTP {status}): {detail}"
                            )
                        },
                    ),
                    _ => (
                        status < 500,
                        "unknown",
                        if detail.is_empty() {
                            format!("{route_name}: connected, but {model} returned HTTP {status}.")
                        } else {
                            format!(
                                "{route_name}: connected, but {model} returned HTTP {status}: {detail}"
                            )
                        },
                    ),
                };
                (
                    StatusCode::OK,
                    json!({
                        "ok": ok,
                        "status": status,
                        "latency": ms,
                        "latencyMs": ms,
                        "chat": chat,
                        "provider": prov_name,
                        "model": model,
                        "summary": summary,
                    }),
                )
            }
            Err(st) => {
                let ms = started.elapsed().as_millis() as u64;
                let code = st.as_u16();
                (
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "status": code,
                        "latency": ms,
                        "latencyMs": ms,
                        "chat": "unknown",
                        "provider": prov_name,
                        "model": model,
                        "summary": format!("{route_name}: could not reach OpenCode Free (HTTP {code})."),
                    }),
                )
            }
        };
    }

    // Kilo / custom OpenAI-compatible catalog reachability check via resolved exit.
    let base = if prov_kind == "kilo" && prov_base.is_empty() {
        super::kilo_service::KILO_BASE
    } else {
        prov_base
    };
    if base.is_empty() {
        return (
            StatusCode::OK,
            json!({
                "ok": false,
                "status": 400,
                "latency": 0,
                "latencyMs": 0,
                "chat": "unknown",
                "provider": prov_name,
                "summary": format!("{route_name}: {prov_name} has no base URL configured."),
            }),
        );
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
            return (
                StatusCode::OK,
                json!({
                    "ok": false,
                    "status": 502,
                    "latency": 0,
                    "latencyMs": 0,
                    "chat": "unknown",
                    "provider": prov_name,
                    "summary": format!("{route_name}: could not connect ({e})."),
                }),
            );
        }
    };
    match req.send().await {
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
                    "provider": prov_name,
                    "summary": if ok {
                        format!("{route_name}: connected, and {prov_name} answered HTTP {st}.")
                    } else {
                        format!("{route_name}: reached, but {prov_name} answered HTTP {st}.")
                    },
                }),
            )
        }
        Err(e) => {
            let ms = started.elapsed().as_millis() as u64;
            (
                StatusCode::OK,
                json!({
                    "ok": false,
                    "status": 502,
                    "latency": ms,
                    "latencyMs": ms,
                    "chat": "unknown",
                    "provider": prov_name,
                    "summary": format!("{route_name}: could not connect to {prov_name} ({e})."),
                }),
            )
        }
    }
}
