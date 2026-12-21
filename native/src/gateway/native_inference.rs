//! Native Bun-free `POST /v1/chat/completions` dispatcher across all 7 provider services.
//! Selects eligible models via `RouteSelector`, updates `ModelRegistry` cooldowns,
//! and keeps every provider strictly isolated.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use super::route_selector::Strategy;
use axum::{body::Body, http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn format_upstream_error(model_id: &str, status: u16, raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(doc) = serde_json::from_str::<Value>(trimmed)
        && let Some(msg) = doc
            .get("error")
            .and_then(|e| e.get("message").or(Some(e)))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    {
        let snippet: String = msg.trim().chars().take(240).collect();
        return format!("{model_id} HTTP {status}: {snippet}");
    }
    if !trimmed.is_empty() {
        let snippet: String = trimmed.chars().take(200).collect();
        return format!("{model_id} HTTP {status}: {snippet}");
    }
    format!("{model_id} HTTP {status}")
}

pub async fn handle_chat_completions(state: &StandaloneState, body: Body) -> Response {
    handle_chat_completions_for(state, "openai", "", body).await
}

pub async fn handle_chat_completions_for(
    state: &StandaloneState,
    protocol: &str,
    key_label: &str,
    body: Body,
) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": { "message": "Request body too large", "type": "invalid_request_error" } }),
        );
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Invalid JSON body", "type": "invalid_request_error" } }),
        );
    };
    let requested = payload.get("model").and_then(Value::as_str);
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let strategy = settings
        .get("strategy")
        .and_then(Value::as_str)
        .map(Strategy::parse)
        .unwrap_or(Strategy::Single);
    let enabled: Vec<String> = settings
        .get("providers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
    let now = now_ms();
    let usable = state.models.usable_for_providers(&refs, now as f64);
    let (candidates, _) = state
        .selector
        .select_candidates(&usable, strategy, requested, now as f64);
    if candidates.is_empty() {
        return super::direct::json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": { "message": "No eligible models available", "type": "server_error" } }),
        );
    }

    let wants_stream = payload
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cooldowns = settings
        .get("cooldowns")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut last_err = "All candidates failed".to_owned();

    for cand in candidates {
        let started = std::time::Instant::now();
        let mut upstream_body = payload.clone();
        if let Some(obj) = upstream_body.as_object_mut() {
            obj.insert("model".into(), Value::String(cand.upstream_id.clone()));
        }
        let prov_cfg = settings
            .get("providers")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|p| {
                    p.get("id").and_then(Value::as_str) == Some(cand.provider_id.as_str())
                })
            });
        let prov_kind = prov_cfg
            .and_then(|p| p.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or(cand.provider_id.as_str());
        let prov_base = prov_cfg
            .and_then(|p| p.get("baseUrl"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let prov_key = prov_cfg
            .and_then(|p| p.get("apiKey"))
            .and_then(Value::as_str);

        let prov_route = prov_cfg
            .and_then(|p| p.get("routeId"))
            .and_then(Value::as_str);
        let (resolved_route, exit) = match super::native_exit_resolver::resolve_exit(
            &settings,
            prov_route,
            &state.proxies,
            now,
        ) {
            Ok(pair) => pair,
            Err(err) => {
                last_err = err;
                continue;
            }
        };

        // Zero-buffering BoringSSL streaming path for OpenCode Free.
        if wants_stream && (prov_kind == "free" || cand.provider_id == "opencode") {
            match state
                .providers
                .opencode
                .send_chat(
                    exit,
                    "cli",
                    "polygate",
                    BTreeMap::new(),
                    upstream_body.clone(),
                    now,
                )
                .await
            {
                Ok((resp, _, _)) => {
                    let status = resp.status();
                    let elapsed = started.elapsed().as_millis() as u64;
                    state.models.record_outcome(
                        &cand.id,
                        status.as_u16(),
                        false,
                        cooldowns,
                        60_000,
                        0.0,
                        now,
                    );
                    state.metrics.record(super::native_metrics::RequestRecord {
                        id: uuid::Uuid::new_v4().simple().to_string(),
                        time: now,
                        model: cand.id.clone(),
                        provider: cand.provider_id.clone(),
                        protocol: protocol.to_owned(),
                        key: key_label.to_owned(),
                        route: resolved_route.clone(),
                        status: status.as_u16(),
                        ms: elapsed,
                        input_tokens: 0,
                        output_tokens: 0,
                        error: if status.is_success() {
                            String::new()
                        } else {
                            format!("HTTP {}", status.as_u16())
                        },
                        has_detail: true,
                    });
                    if status.is_success() {
                        let mut streamed = super::native_streaming::passthrough_body(
                            status,
                            resp.into_body(),
                            &cand.id,
                        );
                        if let Ok(rv) = axum::http::HeaderValue::from_str(&resolved_route) {
                            streamed.headers_mut().insert("x-polygate-route", rv);
                        }
                        return streamed;
                    }
                    let err_raw = axum::body::to_bytes(resp.into_body(), 8 * 1024)
                        .await
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default();
                    last_err = format_upstream_error(&cand.id, status.as_u16(), &err_raw);
                    continue;
                }
                Err(s) => {
                    last_err = format!("HTTP {s}");
                    continue;
                }
            }
        }

        // Zero-buffering SSE streaming path for Kilo and OpenAI-compatible providers.
        if wants_stream && matches!(prov_kind, "kilo" | "openai") {
            let base = if prov_kind == "kilo" && prov_base.is_empty() {
                super::kilo_service::KILO_BASE
            } else {
                prov_base
            };
            if !base.is_empty() {
                let url = format!("{}/chat/completions", base.trim_end_matches('/'));
                let req_builder = match super::native_exit_resolver::request_for_exit(
                    &state.backend.client,
                    &exit,
                    reqwest::Method::POST,
                    &url,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        last_err = e;
                        continue;
                    }
                };
                let mut req = req_builder
                    .header("accept", "text/event-stream")
                    .json(&upstream_body);
                if let Some(k) = prov_key.filter(|s| !s.is_empty()) {
                    req = req.bearer_auth(k);
                }
                match req.send().await {
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        let elapsed = started.elapsed().as_millis() as u64;
                        state
                            .models
                            .record_outcome(&cand.id, status, false, cooldowns, 60_000, 0.0, now);
                        state.metrics.record(super::native_metrics::RequestRecord {
                            id: uuid::Uuid::new_v4().simple().to_string(),
                            time: now,
                            model: cand.id.clone(),
                            provider: cand.provider_id.clone(),
                            protocol: protocol.to_owned(),
                            key: key_label.to_owned(),
                            route: resolved_route.clone(),
                            status,
                            ms: elapsed,
                            input_tokens: 0,
                            output_tokens: 0,
                            error: if status < 400 {
                                String::new()
                            } else {
                                format!("HTTP {status}")
                            },
                            has_detail: true,
                        });
                        if status < 400 {
                            let mut streamed =
                                super::native_streaming::passthrough_sse(resp, &cand.id);
                            if let Ok(rv) = axum::http::HeaderValue::from_str(&resolved_route) {
                                streamed.headers_mut().insert("x-polygate-route", rv);
                            }
                            return streamed;
                        }
                        let err_raw = resp.text().await.unwrap_or_default();
                        last_err = format_upstream_error(&cand.id, status, &err_raw);
                        continue;
                    }
                    Err(e) => {
                        last_err = e.to_string();
                        continue;
                    }
                }
            }
        }

        let outcome = match prov_kind {
            "free" | "opencode" => {
                match state
                    .providers
                    .opencode
                    .send_chat(
                        exit,
                        "cli",
                        "polygate",
                        BTreeMap::new(),
                        upstream_body.clone(),
                        now,
                    )
                    .await
                {
                    Ok((resp, _, _)) => {
                        let status = resp.status().as_u16();
                        let raw = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
                            .await
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                            .unwrap_or_default();
                        let text = if status < 400 {
                            super::native_streaming::collect_sse_to_chat_completion(&cand.id, &raw)
                        } else {
                            raw
                        };
                        Ok((status, text))
                    }
                    Err(s) => Err(format!("HTTP {s}")),
                }
            }
            "kilo" => {
                let base = if prov_base.is_empty() {
                    super::kilo_service::KILO_BASE
                } else {
                    prov_base
                };
                super::kilo_service::send_chat_via_exit(
                    &state.backend.client,
                    &exit,
                    base,
                    prov_key,
                    &cand.upstream_id,
                    &upstream_body,
                )
                .await
                .map(|(st, text, _)| (st, text))
            }
            "openai" if !prov_base.is_empty() => {
                let url = format!("{}/chat/completions", prov_base.trim_end_matches('/'));
                match super::native_exit_resolver::request_for_exit(
                    &state.backend.client,
                    &exit,
                    reqwest::Method::POST,
                    &url,
                ) {
                    Ok(req_builder) => {
                        let mut req = req_builder.json(&upstream_body);
                        if let Some(k) = prov_key.filter(|s| !s.is_empty()) {
                            req = req.bearer_auth(k);
                        }
                        match req.send().await {
                            Ok(resp) => {
                                let status = resp.status().as_u16();
                                let text = resp.text().await.unwrap_or_default();
                                Ok((status, text))
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            "workbuddy" => state
                .providers
                .workbuddy
                .send_chat_via_exit(&exit, None, &cand.upstream_id, &upstream_body, now)
                .await
                .map(|(st, text, _)| (st, text)),
            "qwenwork" => state
                .providers
                .qwenwork
                .send_chat_via_exit(&exit, None, &cand.upstream_id, &upstream_body, now)
                .await
                .map(|(st, text, _)| (st, text)),
            "zai" => state
                .providers
                .zai
                .send_chat_via_exit(&exit, None, &cand.upstream_id, &upstream_body, now)
                .await
                .map(|(st, text, _)| (st, text)),
            "deepai" => state
                .providers
                .deepai
                .send_chat_via_exit(&exit, None, &cand.upstream_id, None, &upstream_body, now)
                .await
                .map(|(st, text, _)| (st, text)),
            "freebuff" => state
                .providers
                .freebuff
                .send_bearer_chat_via_exit(&exit, None, &cand.upstream_id, &upstream_body, now)
                .await
                .map(|(st, text, _)| (st, text)),
            _ => Err("Unsupported native provider".to_owned()),
        };

        match outcome {
            Ok((status, text)) => {
                let elapsed = started.elapsed().as_millis() as u64;
                state.models.record_probe(
                    &cand.id,
                    status,
                    elapsed,
                    status < 400,
                    if status < 400 {
                        None
                    } else {
                        Some(format!("HTTP {status}"))
                    },
                    now,
                );
                state
                    .models
                    .record_outcome(&cand.id, status, false, cooldowns, 60_000, 0.0, now);
                let usage = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("usage").cloned());
                let in_tok = usage
                    .as_ref()
                    .and_then(|u| u.get("prompt_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let out_tok = usage
                    .as_ref()
                    .and_then(|u| u.get("completion_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                state.metrics.record(super::native_metrics::RequestRecord {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    time: now,
                    model: cand.id.clone(),
                    provider: cand.provider_id.clone(),
                    protocol: protocol.to_owned(),
                    key: key_label.to_owned(),
                    route: resolved_route.clone(),
                    status,
                    ms: elapsed,
                    input_tokens: in_tok,
                    output_tokens: out_tok,
                    error: if status < 400 {
                        String::new()
                    } else {
                        format!("HTTP {status}")
                    },
                    has_detail: true,
                });
                state.events.push(super::native_diagnostics::LogEvent {
                    ts_ms: now,
                    level: if status < 400 { "info" } else { "error" }.into(),
                    tag: "requests".into(),
                    message: format!("{} -> HTTP {status} ({elapsed} ms)", cand.id),
                    status: Some(status),
                    provider: Some(cand.provider_id.clone()),
                });
                if status < 400 {
                    if wants_stream {
                        let content = super::native_streaming::extract_text_from_reply(&text);
                        let mut streamed =
                            super::native_streaming::single_chunk_sse(&cand.id, &content);
                        if let Ok(rv) = axum::http::HeaderValue::from_str(&resolved_route) {
                            streamed.headers_mut().insert("x-polygate-route", rv);
                        }
                        return streamed;
                    }
                    let mut resp = Response::new(Body::from(text));
                    *resp.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
                    resp.headers_mut().insert(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("application/json"),
                    );
                    if let Ok(mv) = axum::http::HeaderValue::from_str(&cand.id) {
                        resp.headers_mut().insert("x-polygate-model", mv);
                    }
                    if let Ok(rv) = axum::http::HeaderValue::from_str(&resolved_route) {
                        resp.headers_mut().insert("x-polygate-route", rv);
                    }
                    return resp;
                }
                last_err = format_upstream_error(&cand.id, status, &text);
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    super::direct::json_response(
        StatusCode::BAD_GATEWAY,
        json!({ "error": { "message": last_err, "type": "server_error" } }),
    )
}
