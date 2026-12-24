//! Native Bun-free inference for `/v1/chat/completions`, `/v1/messages`,
//! `/v1/responses` and `/v1/completions`. The request is normalized to chat,
//! tried against eligible models, and answered in the client's protocol.
use super::native_allowance;
use super::native_diagnostics::LogEvent;
use super::native_keys::{ClientKey, Hold, Refusal, forbidden};
use super::native_metrics::RequestRecord;
use super::native_reply::{self, EXCEEDED, Ending, Observer, Usage};
use super::native_server::StandaloneState;
use super::native_upstream::{self, Sent, Target};
use super::route_selector::Strategy;
use crate::protocol::{
    Format,
    input::{self, Issue},
};
use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Protocol {
    /// Name shown in request metrics.
    label: &'static str,
    input: &'static str,
    /// `None` answers in the chat format.
    format: Option<Format>,
}

impl Protocol {
    pub fn route(path: &str) -> Option<Self> {
        let (label, input) = match path {
            "/v1/chat/completions" => ("openai", "chat"),
            "/v1/messages" => ("messages", "anthropic"),
            "/v1/responses" => ("responses", "responses"),
            "/v1/completions" => ("completions", "completions"),
            _ => return None,
        };
        Some(Self {
            label,
            input,
            format: Format::route(path),
        })
    }
}

/// Anthropic clients only recognize errors wrapped in `{"type":"error"}`.
pub(super) fn error_response(
    protocol: Option<Protocol>,
    status: StatusCode,
    kind: &str,
    message: &str,
) -> Response {
    let mut body = json!({"error":{"type":kind,"message":message}});
    if protocol.is_some_and(|p| matches!(p.format, Some(Format::Anthropic))) {
        body["type"] = json!("error");
    }
    super::direct::json_response(status, body)
}

/// A refusal in the client's protocol, with the wait it asks for.
pub(super) fn refusal_response(protocol: Option<Protocol>, refusal: &Refusal) -> Response {
    let mut response = error_response(protocol, refusal.status, refusal.kind, &refusal.message);
    if refusal.retry_after > 0 {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, refusal.retry_after.into());
    }
    response
}

fn paused() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "gateway_paused",
        "Gateway is paused. Resume it in Polygate.",
    )
}

fn upstream_refusal(status: u16, message: String) -> Refusal {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    Refusal::new(status, "upstream_error", message)
}

/// Tokens a refused attempt still used: what the provider says, or else the
/// estimated input.
fn refused_usage(raw: &str, estimate: u64) -> Usage {
    let parsed = serde_json::from_str::<Value>(raw).unwrap_or_default();
    let count = |names: [&str; 2]| {
        names
            .into_iter()
            .find_map(|name| parsed["usage"][name].as_u64())
    };
    Usage {
        input: count(["prompt_tokens", "input_tokens"]).unwrap_or(estimate),
        output: count(["completion_tokens", "output_tokens"]).unwrap_or(0),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn upstream_error(model: &str, status: u16, raw: &str) -> String {
    let raw = raw.trim();
    let parsed = serde_json::from_str::<Value>(raw).unwrap_or_default();
    let error = &parsed["error"];
    let text = error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw);
    if text.is_empty() {
        return format!("{model} HTTP {status}");
    }
    let snippet: String = text.chars().take(240).collect();
    format!("{model} HTTP {status}: {snippet}")
}

/// One attempt's bookkeeping, applied once when its answer has ended.
struct Attempt {
    state: StandaloneState,
    id: String,
    model: String,
    provider: String,
    protocol: &'static str,
    key: String,
    route: String,
    cooldowns: bool,
    began: u64,
    clock: Instant,
    hold: Hold,
}

impl Attempt {
    fn refused(self, status: u16, message: &str, raw: &str) {
        let usage = refused_usage(raw, self.hold.estimate);
        self.record(status, message, usage);
    }

    fn ended(self, ending: Ending, usage: Usage) {
        match ending {
            Ending::Complete => self.record(200, "", usage),
            Ending::Failed(message) => self.record(502, &message, usage),
            Ending::Exceeded => self.record(429, EXCEEDED, usage),
            Ending::Cancelled => self.record(499, "Request cancelled", usage),
        }
    }

    fn record(self, status: u16, error: &str, usage: Usage) {
        self.hold.settle(usage.input.saturating_add(usage.output));
        // A client that left, or a key's own limit, says nothing about the model.
        let neutral = status == 499 || error == EXCEEDED;
        let ms = self.clock.elapsed().as_millis() as u64;
        let ok = status < 400;
        if !neutral {
            let (models, id) = (&self.state.models, &self.model);
            let note = (!ok).then(|| error.to_owned());
            models.record_probe(id, status, ms, ok, note, self.began);
            models.record_outcome(id, status, false, self.cooldowns, 60_000, 0.0, self.began);
        }
        self.state.events.push(LogEvent {
            id: 0,
            ts_ms: self.began,
            level: if ok || neutral { "info" } else { "error" }.into(),
            tag: "requests".into(),
            message: format!("{} -> HTTP {status} ({ms} ms)", self.model),
            status: Some(status),
            provider: Some(self.provider.clone()),
        });
        self.state.metrics.record(RequestRecord {
            id: self.id,
            time: self.began,
            model: self.model,
            provider: self.provider,
            protocol: self.protocol.to_owned(),
            key: self.key,
            route: self.route,
            status,
            ms,
            input_tokens: usage.input,
            output_tokens: usage.output,
            error: error.to_owned(),
            has_detail: true,
        });
    }
}

fn answer(body: Body, streaming: bool, model: &str, route: &str) -> Response {
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    let (kind, cache) = if streaming {
        ("text/event-stream; charset=utf-8", "no-cache, no-store")
    } else {
        ("application/json; charset=utf-8", "no-store")
    };
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if streaming {
        headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    }
    for (name, value) in [("x-polygate-model", model), ("x-polygate-route", route)] {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(name, value);
        }
    }
    response
}

/// How long a request may wait in line, and an upstream may stay silent.
fn patience(settings: &Value) -> Duration {
    let timeout = settings["timeoutMs"].as_u64().unwrap_or(120_000);
    Duration::from_millis(timeout.clamp(1_000, 600_000))
}

pub(super) async fn handle(
    state: &StandaloneState,
    protocol: Protocol,
    key: ClientKey,
    body: Body,
) -> Response {
    let refuse =
        |status, kind: &str, message: &str| error_response(Some(protocol), status, kind, message);
    let invalid = |message: &str| refuse(StatusCode::BAD_REQUEST, "invalid_request_error", message);
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request_error",
            "Request exceeds 8 MiB",
        );
    };
    let Ok(request) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid("Invalid JSON body");
    };
    drop(bytes);
    let streaming = request["stream"] == true;
    let chat = match input::normalize(protocol.input, request) {
        Ok(chat) => chat,
        Err(Issue::Invalid(message)) => return invalid(&message),
        Err(Issue::Unsupported) => {
            return refuse(
                StatusCode::BAD_REQUEST,
                "unsupported_parameter",
                "Send the conversation in input; previous_response_id continuation is not supported by this gateway.",
            );
        }
        Err(Issue::Compatibility) => {
            return invalid("The request contains a field in an unsupported format");
        }
    };
    let asked = chat["n"].as_u64().unwrap_or(1).clamp(1, 128) as usize;

    let root = &state.backend.state_dir;
    let limits = crate::storage::load_settings(root).unwrap_or(json!({}));
    if limits["enabled"] == false {
        return refusal_response(Some(protocol), &paused());
    }
    let permit = match state.keys.admit(&key, &limits, patience(&limits)).await {
        Ok(permit) => permit,
        Err(refusal) => return refusal_response(Some(protocol), &refusal),
    };
    // Settings and the key itself may have changed while the request waited.
    let renewed = state.keys.renew(root, &key);
    let key = match renewed.and_then(|key| state.keys.check_rate(&key).map(|()| key)) {
        Ok(key) => key,
        Err(refusal) => return refusal_response(Some(protocol), &refusal),
    };
    let settings = crate::storage::load_settings(root).unwrap_or(json!({}));
    if settings["enabled"] == false {
        return refusal_response(Some(protocol), &paused());
    }
    let strategy = settings["strategy"]
        .as_str()
        .map_or(Strategy::Single, Strategy::parse);
    let providers = settings["providers"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let enabled: Vec<&str> = providers
        .iter()
        .filter(|p| p["enabled"] == true)
        .filter_map(|p| p["id"].as_str())
        .collect();
    let cooldowns = settings["cooldowns"].as_bool().unwrap_or(true);
    let timeout = patience(&settings);

    let now = now_ms();
    let mut usable = state.models.usable_for_providers(&enabled, now as f64);
    let asked_for = chat["model"].as_str().unwrap_or_default();
    let chain_members: Option<Vec<String>> = settings
        .get("chains")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|c| {
                    c.get("name").and_then(Value::as_str) == Some(asked_for)
                        || c.get("id").and_then(Value::as_str) == Some(asked_for)
                })
                .and_then(|c| c.get("models").and_then(Value::as_array))
                .map(|m| {
                    m.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
        });
    let known = if let Some(ref members) = chain_members {
        usable
            .iter()
            .any(|m| members.iter().any(|x| x == &m.id || x == &m.upstream_id))
    } else {
        usable
            .iter()
            .any(|m| m.id == asked_for || m.upstream_id == asked_for)
    };
    usable.retain(|m| key.may_use(&m.id, &m.upstream_id));
    let still_allowed = if let Some(ref members) = chain_members {
        usable
            .iter()
            .any(|m| members.iter().any(|x| x == &m.id || x == &m.upstream_id))
    } else {
        usable
            .iter()
            .any(|m| m.id == asked_for || m.upstream_id == asked_for)
    };
    if known && !still_allowed {
        return refusal_response(Some(protocol), &forbidden());
    }
    let needs = super::native_routing::needs_of(&chat);
    let (mut candidates, _) = super::native_routing::expand_candidates(
        &settings,
        &usable,
        chat["model"].as_str(),
        needs,
        strategy,
        &state.selector,
        now as f64,
    );
    let fallback_enabled = settings["fallback"].as_bool().unwrap_or(true);
    let max_retries = settings["retries"].as_u64().unwrap_or(1).clamp(0, 5) as usize;
    if !fallback_enabled && candidates.len() > 1 {
        candidates.truncate(1);
    }
    if candidates.is_empty() {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            "No eligible models available",
        );
    }

    let estimate = needs.tokens;
    let trim_enabled = settings["trimTools"].as_bool().unwrap_or(true);
    let failover_enabled = settings["failover"].as_bool().unwrap_or(true);
    // Kept with the answer, so the slot frees up only when the answer has ended.
    let mut permit = Some(permit);
    let mut last = upstream_refusal(502, "All candidates failed".to_owned());
    for model in &candidates {
        let config = providers
            .iter()
            .find(|p| p["id"].as_str() == Some(&model.provider_id))
            .unwrap_or(&Value::Null);
        let kind = config["kind"].as_str().unwrap_or(&model.provider_id);
        let bound = if key.metered() {
            let names = (model.id.as_str(), model.upstream_id.as_str());
            match native_allowance::bound(kind, names, model.output, &chat, estimate) {
                Ok(bound) => Some(bound),
                // A later model may still have a countable answer.
                Err(message) => {
                    last = Refusal::new(StatusCode::BAD_REQUEST, "invalid_request_error", message);
                    continue;
                }
            }
        } else {
            None
        };
        let primary_route = config["routeId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| settings["routeId"].as_str().filter(|s| !s.is_empty()));
        let route_ids: Vec<String> = {
            let mut ids: Vec<String> = if let Some(rid) = primary_route {
                let mut list = vec![rid.to_owned()];
                if failover_enabled
                    && let Some(extra_ids) = config.pointer("/routes/ids").and_then(Value::as_array)
                {
                    for extra in extra_ids.iter().filter_map(Value::as_str) {
                        if !extra.is_empty() && !list.iter().any(|x| x == extra) {
                            list.push(extra.to_owned());
                        }
                    }
                }
                list
            } else if failover_enabled {
                let ordered = super::route_selector::RouteSelector::route_order(
                    &settings,
                    &model.provider_id,
                    now as f64,
                );
                if ordered.is_empty() {
                    vec!["direct".to_owned()]
                } else {
                    ordered
                }
            } else {
                vec!["direct".to_owned()]
            };
            let paused_set: Vec<String> = config
                .pointer("/routes/paused")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if ids.len() > 1 {
                let routes_arr = settings.get("routes").and_then(Value::as_array);
                let filtered: Vec<String> = ids
                    .iter()
                    .filter(|rid| {
                        if paused_set.iter().any(|p| p == *rid) {
                            return false;
                        }
                        let meta = routes_arr.and_then(|arr| {
                            arr.iter()
                                .find(|r| r.get("id").and_then(Value::as_str) == Some(rid.as_str()))
                        });
                        if let Some(m) = meta {
                            if m.get("enabled").and_then(Value::as_bool) == Some(false)
                                || m.get("paused").and_then(Value::as_bool) == Some(true)
                            {
                                return false;
                            }
                            if m.get("exhaustedUntil")
                                .and_then(Value::as_u64)
                                .is_some_and(|u| u > now)
                            {
                                return false;
                            }
                        }
                        true
                    })
                    .cloned()
                    .collect();
                if !filtered.is_empty() {
                    ids = filtered;
                }
            }
            ids
        };

        let mut model_chat = chat.clone();
        let mut trimmed_once = false;
        let mut images_dropped = false;
        let mut retries_left = max_retries;
        let mut route_idx = 0usize;
        while route_idx < route_ids.len() {
            let candidate_route = &route_ids[route_idx];
            route_idx += 1;
            let resolved = super::native_exit_resolver::resolve_exit(
                &settings,
                Some(candidate_route.as_str()),
                &state.proxies,
                now,
            );
            let (route, exit) = match resolved {
                Ok(pair) => pair,
                Err(message) => {
                    last = upstream_refusal(502, message);
                    continue;
                }
            };
            // A key changed or removed during an earlier attempt stops here.
            let reserved = state.keys.renew(root, &key).and_then(|key| {
                let names = (model.id.as_str(), model.upstream_id.as_str());
                state.keys.reserve(root, &key, names, estimate, bound.clone())
            });
            let hold = match reserved {
                Ok(hold) => hold,
                Err(refusal) => return refusal_response(Some(protocol), &refusal),
            };
            let allowance = hold.allowance;
            let attempt = Attempt {
                state: state.clone(),
                id: uuid::Uuid::new_v4().simple().to_string(),
                model: model.id.clone(),
                provider: model.provider_id.clone(),
                protocol: protocol.label,
                key: if key.name.is_empty() {
                    key.id.clone()
                } else {
                    key.name.clone()
                },
                route: route.clone(),
                cooldowns,
                began: now_ms(),
                clock: Instant::now(),
                hold,
            };
            let target = Target {
                model,
                config,
                exit,
                timeout,
                now,
            };
            let (upstream, guard) =
                match native_upstream::send(state, target, model_chat.clone()).await {
                    Ok(Sent::Stream(body, guard)) => (body, guard),
                    Ok(Sent::Refused(status, text)) => {
                        let exhausted =
                            super::native_routing::is_exhausted_refusal(status, &text);
                        last = upstream_refusal(status, upstream_error(&model.id, status, &text));
                        attempt.refused(status, &last.message, &text);
                        // If the model rejects images, retry once with image parts replaced by a note.
                        if needs.images
                            && !images_dropped
                            && super::native_routing::refuses_images(status, &text)
                            && let Some(no_img) = super::native_routing::without_images(&model_chat)
                        {
                            images_dropped = true;
                            model_chat = no_img;
                            route_idx -= 1;
                            continue;
                        }
                        // On FreeUsageLimit with non-core tools, retry once trimmed.
                        if exhausted
                            && trim_enabled
                            && !key.agent
                            && !trimmed_once
                            && let Some(trimmed) =
                                super::native_routing::core_only_chat(&model_chat)
                        {
                            trimmed_once = true;
                            model_chat = trimmed;
                            route_idx -= 1;
                            continue;
                        }
                        if matches!(status, 400 | 422) {
                            return refusal_response(Some(protocol), &last);
                        }
                        if matches!(status, 502..=504) && retries_left > 0 {
                            retries_left -= 1;
                            route_idx -= 1;
                            continue;
                        }
                        if exhausted && route_idx < route_ids.len() {
                            continue;
                        }
                        break;
                    }
                    Err(message) => {
                        if message.starts_with("No eligible") {
                            attempt.hold.settle(0);
                        } else {
                            attempt.record(502, &message, Usage::default());
                        }
                        last = upstream_refusal(502, message);
                        if retries_left > 0 && route_idx == route_ids.len() {
                            retries_left -= 1;
                            route_idx -= 1;
                            continue;
                        }
                        if route_idx < route_ids.len() {
                            continue;
                        }
                        break;
                    }
                };
            let observer = Observer::new(asked, guard).metered(estimate, allowance);
            if streaming {
                let permit = permit.take();
                let on_end = Box::new(move |ending, usage| {
                    attempt.ended(ending, usage);
                    drop(permit);
                });
                let upstream = super::native_routing::wrap_stream_arg_repair(
                    upstream,
                    model_chat.get("tools"),
                );
                let body = native_reply::relay(
                    upstream,
                    observer,
                    protocol.format,
                    &model.id,
                    timeout,
                    on_end,
                );
                return answer(body, true, &model.id, &route);
            }
            let observer =
                observer.on_end(Box::new(move |ending, usage| attempt.ended(ending, usage)));
            match native_reply::collect(upstream, observer, timeout).await.0 {
                Ok(mut data) => {
                    super::native_routing::repair_completion_tool_args(
                        &mut data,
                        model_chat.get("tools"),
                    );
                    data["model"] = json!(model.id);
                    let data = match protocol.format {
                        Some(format) => format.convert(&data, &model.id).unwrap_or(data),
                        None => data,
                    };
                    return answer(Body::from(data.to_string()), false, &model.id, &route);
                }
                Err(message) if message == EXCEEDED => {
                    let refusal = Refusal::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "insufficient_quota",
                        message,
                    );
                    return refusal_response(Some(protocol), &refusal);
                }
                Err(message) => {
                    last = upstream_refusal(502, format!("{}: {message}", model.id));
                    break;
                }
            }
        }
    }
    refusal_response(Some(protocol), &last)
}
