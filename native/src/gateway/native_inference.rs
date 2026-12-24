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
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SPREAD_CURSOR: AtomicUsize = AtomicUsize::new(0);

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
    detail: Value,
}

impl Attempt {
    fn refused(self, status: u16, message: &str, raw: &str, skip_model_cooldown: bool) {
        let usage = refused_usage(raw, self.hold.estimate);
        self.record_inner(status, message, usage, skip_model_cooldown);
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
        self.record_inner(status, error, usage, false);
    }

    fn record_inner(mut self, status: u16, error: &str, usage: Usage, skip_model_cooldown: bool) {
        self.hold.settle(usage.input.saturating_add(usage.output));
        // A client that left, a key's own limit, or an exit-level 429 says nothing about the model.
        let neutral = status == 499 || error == EXCEEDED;
        let ms = self.clock.elapsed().as_millis() as u64;
        let ok = status < 400;
        if !neutral && !skip_model_cooldown {
            let (models, id) = (&self.state.models, &self.model);
            let note = (!ok).then(|| error.to_owned());
            models.record_probe(id, status, ms, ok, note, self.began);
            models.record_outcome(id, status, false, self.cooldowns, 60_000, 0.0, self.began);
        }
        if let Some(attempts) = self.detail.get_mut("attempts").and_then(Value::as_array_mut) {
            attempts.push(json!({
                "model": self.model,
                "route": self.route,
                "ms": ms,
                "error": error,
                "response": { "status": status },
            }));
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
            account_id: String::new(),
            route: self.route,
            status,
            ms,
            input_tokens: usage.input,
            output_tokens: usage.output,
            error: error.to_owned(),
            has_detail: true,
            detail: Some(self.detail),
        });
    }
}

fn answer(
    body: Body,
    streaming: bool,
    model: &str,
    route: &str,
    chain: Option<&str>,
    skipped: &[String],
    tools_trimmed: bool,
) -> Response {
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
    if let Some(ch) = chain.filter(|s| !s.is_empty())
        && let Ok(v) = HeaderValue::from_str(ch)
    {
        headers.insert("x-polygate-chain", v);
    }
    if !skipped.is_empty()
        && let Ok(v) = HeaderValue::from_str(&skipped.join(","))
    {
        headers.insert("x-polygate-skipped", v);
    }
    if tools_trimmed {
        headers.insert("x-polygate-tools-trimmed", HeaderValue::from_static("1"));
    }
    response
}

fn collect_affinity_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for name in [
        "x-session-id",
        "x-conversation-id",
        "x-session-affinity",
        "x-opencode-session-id",
        "x-zcode-affinity-scope",
        "x-deepai-group",
        "x-freebuff-workspace-id",
    ] {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok())
            && !val.trim().is_empty()
        {
            out.insert(name.to_owned(), val.trim().to_owned());
        }
    }
    out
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
    headers: &HeaderMap,
    body: Body,
) -> Response {
    let incoming_headers = collect_affinity_headers(headers);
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
    let cooldowns = settings["cooldowns"].as_bool().unwrap_or(false);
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
    let exhausted_failover = settings["exhaustedFailover"].as_bool().unwrap_or(true);
    let allow_direct = settings["allowDirect"].as_bool().unwrap_or(false);
    let rotate_on = settings["rotate"].as_bool().unwrap_or(false);
    let spread_direct = settings["spreadDirect"].as_bool().unwrap_or(false);
    let chain_header = chain_members.as_ref().map(|_| asked_for.to_owned());
    let mut skipped_models: Vec<String> = Vec::new();
    let mut prior_attempts: Vec<Value> = Vec::new();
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
                    skipped_models.push(model.id.clone());
                    last = Refusal::new(StatusCode::BAD_REQUEST, "invalid_request_error", message);
                    continue;
                }
            }
        } else {
            None
        };
        let routes_arr = settings.get("routes").and_then(Value::as_array);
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
        let route_usable = |rid: &str| -> bool {
            if paused_set.iter().any(|p| p == rid) {
                return false;
            }
            if let Some(m) = routes_arr.and_then(|arr| {
                arr.iter()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(rid))
            }) {
                if m.get("enabled").and_then(Value::as_bool) == Some(false)
                    || m.get("paused").and_then(Value::as_bool) == Some(true)
                {
                    return false;
                }
                if m.get("cooldownUntil")
                    .and_then(Value::as_u64)
                    .is_some_and(|u| u > now)
                {
                    return false;
                }
                if (kind == "free" || kind.is_empty())
                    && m.get("exhaustedUntil")
                        .and_then(Value::as_u64)
                        .is_some_and(|u| u > now)
                {
                    return false;
                }
            }
            true
        };
        let explicit_ids: Option<Vec<String>> = config
            .pointer("/routes/ids")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .or_else(|| {
                config["routeId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_owned()])
            });
        let allow_backups = config
            .pointer("/routes/backups")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && exhausted_failover;
        let append_global_backups = |ids: &mut Vec<String>| {
            if let Some(arr) = routes_arr {
                for r in arr {
                    let rid = r.get("id").and_then(Value::as_str).unwrap_or("");
                    if rid.is_empty()
                        || r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                        || ids.iter().any(|x| x == rid)
                    {
                        continue;
                    }
                    let rkind = r.get("kind").and_then(Value::as_str).unwrap_or("");
                    if rkind == "direct" && !allow_direct {
                        continue;
                    }
                    if route_usable(rid) {
                        ids.push(rid.to_owned());
                    }
                }
            }
        };
        let mut route_ids: Vec<String> = Vec::new();
        if let Some(exp) = explicit_ids {
            for rid in exp {
                if route_usable(&rid) && !route_ids.iter().any(|x| x == &rid) {
                    route_ids.push(rid);
                }
            }
            if allow_backups {
                append_global_backups(&mut route_ids);
            }
            if route_ids.is_empty() {
                return refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "route_unavailable",
                    "None of the routes chosen for this provider can take this request right now.",
                );
            }
        } else {
            if rotate_on
                && let Some(arr) = routes_arr
            {
                let mut pool: Vec<String> = arr
                    .iter()
                    .filter(|r| !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false))
                    .filter(|r| {
                        r.get("kind").and_then(Value::as_str) != Some("direct") || spread_direct
                    })
                    .filter_map(|r| r.get("id").and_then(Value::as_str))
                    .filter(|rid| route_usable(rid))
                    .map(str::to_owned)
                    .collect();
                if pool.len() > 1 {
                    let off = SPREAD_CURSOR.fetch_add(1, Ordering::Relaxed) % pool.len();
                    pool.rotate_left(off);
                }
                route_ids.extend(pool);
            }
            if route_ids.is_empty()
                && let Some(active) = settings["routeId"].as_str().filter(|s| !s.is_empty())
                && route_usable(active)
            {
                route_ids.push(active.to_owned());
            }
            if failover_enabled || exhausted_failover {
                append_global_backups(&mut route_ids);
            }
            if route_ids.is_empty() && routes_arr.is_none() {
                route_ids.push("direct".to_owned());
            }
            if route_ids.is_empty() {
                return refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "route_unavailable",
                    "All configured routes are unavailable or cooling down.",
                );
            }
        }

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
            let detail = json!({
                "cooldownsEnabled": cooldowns,
                "clientShape": {
                    "protocol": protocol.label,
                    "stream": streaming,
                    "requestedModel": asked_for,
                    "tools": needs.tools,
                    "images": needs.images,
                    "estimatedTokens": estimate,
                },
                "route": { "id": route, "name": route, "kind": route },
                "attempts": prior_attempts,
            });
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
                detail,
            };
            let target = Target {
                model,
                config,
                exit,
                timeout,
                now,
                incoming_headers: incoming_headers.clone(),
            };
            let (upstream, guard) =
                match native_upstream::send(state, target, model_chat.clone()).await {
                    Ok(Sent::Stream(body, guard)) => (body, guard),
                    Ok(Sent::Refused(status, text)) => {
                        let exhausted =
                            super::native_routing::is_exhausted_refusal(status, &text);
                        let kilo_addr_limit = kind == "kilo"
                            && super::kilo_service::is_address_limit(status, &text);
                        last = upstream_refusal(status, upstream_error(&model.id, status, &text));
                        prior_attempts.push(json!({
                            "model": model.id,
                            "route": route,
                            "error": last.message,
                            "response": { "status": status },
                        }));
                        attempt.refused(status, &last.message, &text, exhausted || kilo_addr_limit);
                        if kilo_addr_limit && route_idx >= route_ids.len() {
                            state.models.pause_provider(
                                "kilo",
                                (now + super::kilo_service::KILO_LIMIT_PAUSE_MS) as f64,
                                "Kilo free address limit reached",
                            );
                        }
                        if exhausted && !matches!(route.as_str(), "psiphon" | "surfshark" | "warp") {
                            let _ = crate::storage::update_settings(root, |s| {
                                if let Some(arr) = s.get_mut("routes").and_then(Value::as_array_mut)
                                    && let Some(rt) = arr.iter_mut().find(|r| {
                                        r.get("id").and_then(Value::as_str) == Some(route.as_str())
                                    })
                                    && let Some(obj) = rt.as_object_mut()
                                {
                                    obj.insert("exhaustedUntil".into(), json!(now + 15 * 60_000));
                                }
                                Ok::<_, std::convert::Infallible>(())
                            });
                        }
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
                        if (exhausted || kilo_addr_limit) && route_idx < route_ids.len() {
                            continue;
                        }
                        skipped_models.push(model.id.clone());
                        break;
                    }
                    Err(message) => {
                        prior_attempts.push(json!({
                            "model": model.id,
                            "route": route,
                            "error": message,
                            "response": { "status": 502 },
                        }));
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
                        skipped_models.push(model.id.clone());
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
                return answer(
                    body,
                    true,
                    &model.id,
                    &route,
                    chain_header.as_deref(),
                    &skipped_models,
                    trimmed_once,
                );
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
                    return answer(
                        Body::from(data.to_string()),
                        false,
                        &model.id,
                        &route,
                        chain_header.as_deref(),
                        &skipped_models,
                        trimmed_once,
                    );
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
