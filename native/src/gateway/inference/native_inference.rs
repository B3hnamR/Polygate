//! Native Bun-free inference for `/v1/chat/completions`, `/v1/messages`,
//! `/v1/responses` and `/v1/completions`. The request is normalized to chat,
//! tried against eligible models, and answered in the client's protocol.
use super::native_allowance;
use super::native_request_log::RequestLog;
use std::sync::{Arc,Mutex};
use super::native_keys::{ClientKey, Hold, Refusal, forbidden};
use super::native_metrics::RequestRecord;
use super::native_reply::{self, EXCEEDED, Ending, Observer, Usage};
use super::native_route_dispatch::{self, RouteSendOutcome};
use super::native_server::StandaloneState;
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
    let usage = if parsed["usage"].is_null() { &parsed["error"]["usage"] } else { &parsed["usage"] };
    let count = |names: [&str; 2]| {
        names
            .into_iter()
            .find_map(|name| usage[name].as_u64().filter(|n| *n <= super::tokens::MAX_TOKENS))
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

/// One attempt's bookkeeping, applied once when its answer has ended.
struct Attempt {
    state: StandaloneState,
    id: String,
    model: String,
    revision: u64,
    provider: String,
    protocol: &'static str,
    key: String,
    account_id:String,
    route: String,
    cooldowns: bool,
    first_pause_ms: u64,
    began: u64,
    clock: Instant,
    log:Arc<Mutex<RequestLog>>,
    hold: Hold,
    learned_output: Option<(String, u64)>,
    retry_after:u64,
    detail: Value,
}

impl Attempt {
    fn refused(self, status: u16, message: &str, raw: &str, skip_model_cooldown: bool) {
        let usage = refused_usage(raw, self.hold.estimate);
        self.record_inner(status, message, usage, skip_model_cooldown);
    }

    fn ended(self, ending: Ending, usage: Usage) {
        match ending {
            Ending::Complete => {
                if let Some((upstream, next)) = &self.learned_output {
                    self.state.models.learn_current_output(&self.model, self.revision, upstream, *next);
                }
                self.record(200, "", usage);
            }
            Ending::Timeout => self.record(504, "Upstream stopped responding", usage),
            Ending::Failed(message) => self.record(502, &message, usage),
            Ending::Exceeded => self.record(429, EXCEEDED, usage),
            Ending::Cancelled => self.record(499, "Request cancelled", usage),
        }
    }

    fn record(self, status: u16, error: &str, usage: Usage) {
        self.record_inner(status, error, usage, false);
    }

    fn record_inner(self, status: u16, error: &str, usage: Usage, skip_model_cooldown: bool) {
        self.hold.settle(usage.input.saturating_add(usage.output));
        // A client that left, a key's own limit, or an exit-level 429 says nothing about the model.
        let neutral = status == 499 || error == EXCEEDED;
        let ms = self.clock.elapsed().as_millis() as u64;
        let ok = status < 400;
        if !neutral && !skip_model_cooldown {
            let (models, id) = (&self.state.models, &self.model);
            let note = (!ok).then(|| error.to_owned());
            models.record_attempt(id, self.revision, status, ms, note, self.began,
                self.cooldowns, self.first_pause_ms, self.retry_after as f64 * 1000., now_ms());
        }
        self.log.lock().unwrap_or_else(|e|e.into_inner()).record(RequestRecord {
            id: self.id,
            time: self.began,
            model: self.model,
            provider: self.provider,
            protocol: self.protocol.to_owned(),
            key: self.key,
            account_id: self.account_id,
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

fn route_label_header(settings: &Value, id: &str) -> String {
    let name = super::native_route_test::route_display_name(settings, id);
    let label = super::native_diagnostics::redact(&name);
    url::form_urlencoded::byte_serialize(label.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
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
    let shown = skipped.len().min(10);
    let separator = if chain.is_some() || shown < skipped.len() { ", " } else { "," };
    let mut summary = skipped[..shown].join(separator);
    if shown < skipped.len() {
        summary.push_str(&format!(", +{} more", skipped.len() - shown));
    }
    if !summary.is_empty()
        && let Ok(v) = HeaderValue::from_str(&summary)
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
    let client_detail = json!({"body":super::request_shape::body(&request,bytes.len()),"headers":super::request_shape::headers(headers)});
    let request_size = bytes.len();
    drop(bytes);
    let workspace_shape = protocol.input == "chat"
        && super::native_workspace::accepts_chat(&request);
    let workspace_id = request.get("workspace_id").cloned();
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
    let all=state.models.all();
    let asked_for=super::native_routing::resolve_alias(chat["model"].as_str().unwrap_or_default().trim(),&settings,&all);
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
    if !matches!(asked_for,""|"auto"|"auto:smart"|"auto:fast"){
        let chain=settings["chains"].as_array().into_iter().flatten().find(|c|c["name"]==asked_for);
        if chain.is_some_and(|c|c["enabled"]==false){return refuse(StatusCode::NOT_FOUND,"model_not_found","This chain is disabled");}
        if chain.is_none(){
            let Some(m)=all.iter().find(|m|m.id==asked_for).or_else(||all.iter().find(|m|m.upstream_id==asked_for)) else{
                return refuse(StatusCode::NOT_FOUND,"model_not_found","Unknown model. Use a model from /v1/models.");
            };
            if !enabled.contains(&m.provider_id.as_str()){return refuse(StatusCode::NOT_FOUND,"model_not_found","Model belongs to a disabled provider");}
            if !key.may_use(&m.id,&m.upstream_id){return refusal_response(Some(protocol),&forbidden());}
            if m.cooldown_until>now as f64{
                let (date,hour,minute)=super::native_zai_maint::local_date_parts(m.cooldown_until as u64,0.);
                let mut err=Refusal::new(StatusCode::TOO_MANY_REQUESTS,"model_paused",format!("{} is cooling down until {date} {hour:02}:{minute:02} UTC. Manage cooldowns on the Models page.",m.id));
                err.retry_after=(m.cooldown_until as u64).saturating_sub(now).div_ceil(1000).max(1);
                return refusal_response(Some(protocol),&err);
            }
            if m.state==super::model_registry::ModelState::Unavailable {
                let mut retry=m.clone();
                retry.state=super::model_registry::ModelState::Unchecked;
                usable.push(retry);
            }
        }
    }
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
    let (candidates, _) = super::native_routing::dispatch_candidates(
        &settings,
        &usable,
        Some(asked_for),
        needs,
        strategy,
        &state.selector,
        now as f64,
    );
    let max_retries = settings["retries"].as_u64().unwrap_or(1).clamp(0, 2) as usize;
    if candidates.is_empty() {
        let reason = if chain_members.is_some() {
            format!("No eligible models available for chain {asked_for}")
        } else {
            "No eligible models available".to_owned()
        };
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            &reason,
        );
    }

    // Admission and billing include protocol overhead. The selector only sizes content.
    let estimate = super::catalog::estimate(&chat)["input_tokens"]
        .as_u64()
        .unwrap_or_default();
    let trim_enabled = settings["trimTools"].as_bool().unwrap_or(true);
    let chain_header = chain_members.as_ref().map(|_| asked_for.to_owned());
    let mut skipped_models: Vec<String> = super::native_routing::capability_skips(
        &settings, asked_for, &usable, &candidates, needs,
    ).into_iter().map(|(id, reason)| format!("{id} ({reason})")).collect();
    let log=Arc::new(Mutex::new(RequestLog::new(state,chain_header.clone())));
    // Kept with the answer, so the slot frees up only when the answer has ended.
    let mut permit = Some(permit);
    let mut last = upstream_refusal(502, "All candidates failed".to_owned());
    let automatic=matches!(asked_for,""|"auto"|"auto:smart"|"auto:fast");
    let mut limited=std::collections::HashSet::new();
    let mut attempted=0;
    for model in &candidates {
        if automatic && attempted>=3 {break;}
        if limited.contains(&model.provider_id){
            log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
            skipped_models.push(model.id.clone());
            continue;
        }
        let config = providers
            .iter()
            .find(|p| p["id"].as_str() == Some(&model.provider_id))
            .unwrap_or(&Value::Null);
        let kind = config["kind"].as_str().unwrap_or(&model.provider_id);
        if kind=="freebuff" && super::native_workspace::active(&settings) &&
            (!workspace_shape || workspace_id.as_ref().is_some_and(|id|*id!=settings["freebuff"]["workspace"]["workspaceId"])
            || super::native_workspace::chat_prompt(&settings,&chat).is_none()){
            if candidates.len()>1 {continue}
            return invalid("Workspace chat accepts a single user text message and optional matching workspace_id");
        }
        let mut bound = if key.metered() {
            let names = (model.id.as_str(), model.upstream_id.as_str());
            match native_allowance::bound(kind, names, model.output, &chat, estimate) {
                Ok(bound) => Some(bound),
                // A later model may still have a countable answer.
                Err(message) => {
                    log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
                    skipped_models.push(model.id.clone());
                    last = Refusal::new(StatusCode::BAD_REQUEST, "invalid_request_error", message);
                    continue;
                }
            }
        } else {
            None
        };
        let route_ids = match super::native_route_plan::plan(
            &settings,
            config,
            kind,
            now,
            &super::native_route_plan::SPREAD_CURSOR,&model.id,false,
        ) {
            Ok(ids) => ids,
            Err(message) => {
                last=Refusal::new(StatusCode::SERVICE_UNAVAILABLE,"route_unavailable",message);
                log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
                skipped_models.push(model.id.clone());
                continue;
            }
        };

        attempted+=1;
        let mut model_chat = chat.clone();
        let mut reduced_output = None;
        if kind == "openai" {
            super::output_retry::clamp(&mut model_chat, model.output);
        }
        if matches!(kind, "free" | "opencode") {
            super::native_tool_guard::apply_opencode_tool_steering(&mut model_chat);
        }
        let mut trimmed_once = false;
        let mut tool_nudged_once = false;
        let mut images_dropped = false;
        let mut retries_left = max_retries;
        let mut route_idx = 0usize;
        while route_idx < route_ids.len() {
            let candidate_route = &route_ids[route_idx];
            route_idx += 1;
            let route = candidate_route.clone();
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
            let route_kind = settings["routes"].as_array().into_iter().flatten().find(|r| r["id"] == route)
                .and_then(|r|r["kind"].as_str()).unwrap_or(&route);
            let detail = json!({
                "v":1, "client":client_detail,
                "cooldownsEnabled": cooldowns,
                "clientShape": {
                    "protocol": protocol.label,
                    "stream": streaming,
                    "requestedModel": asked_for,
                    "tools": needs.tools,
                    "images": needs.images,
                    "estimatedTokens": estimate,
                },
                "route": { "id": route, "name": route, "kind": route_kind },

            });
            let mut attempt = Attempt {
                state: state.clone(),
                id: uuid::Uuid::new_v4().simple().to_string(),
                model: model.id.clone(),
                revision: model.revision,
                provider: model.provider_id.clone(),
                protocol: protocol.label,
                account_id:String::new(),
                key: if key.name.is_empty() {
                    key.id.clone()
                } else {
                    key.name.clone()
                },
                route: route.clone(),
                cooldowns,
                first_pause_ms: if kind == "kilo" {
                    super::kilo_service::KILO_MODEL_PAUSE_MS
                } else {
                    60_000
                },
                began: now_ms(),
                clock: Instant::now(),
                log:log.clone(),
                hold,
                learned_output: None,
                retry_after:0,
                detail,
            };
            // Box before composing task-local observers. Moving the full dispatch
            // future through each wrapper can overflow a Windows debug worker.
            let dispatch = Box::pin(native_route_dispatch::send_on_route(
                state,
                &settings,
                model,
                config,
                kind,
                candidate_route,
                &model_chat,
                timeout,
                now,
                &incoming_headers,
                None,
            ));
            let tracked = super::pool_coordinator::track_account(dispatch);
            let observed = super::native_retry::observe(tracked);
            let (((outcome, account_id), (wait_status, wait)), outbound) =
                super::native_retry::track_send(observed).await;
            let dispatched = outbound.is_some();
            if dispatched && matches!(kind, "openai" | "kilo") {
                let standby = route_ids.iter().skip(route_idx).find(|id|
                    super::native_route_plan::may_advance(&settings,config,id,false)
                    && (*id != "proxy-pool" || state.proxies.ready_count(now_ms()) > 0));
                super::route_health::Delivery {
                    root, snapshot:&settings, id:candidate_route, standby:standby.map(String::as_str),
                    now:now_ms(), ms:attempt.clock.elapsed().as_millis() as u64,
                }.record(&outcome,wait_status,&state.events);
            }
            if let Some(info) = outbound {
                attempt.detail["outbound"] = info;
            }
            attempt.account_id = account_id;
            let (upstream,guard,route)=match outcome {
                RouteSendOutcome::Stream {
                    route_label,
                    region,
                    body,
                    guard,
                } => {
                    attempt.route = route_label.clone();
                    if let Some(ref reg) = region
                        && let Some(rt) = attempt.detail.get_mut("route").and_then(Value::as_object_mut)
                    {
                        rt.insert("region".into(), json!(reg));
                    }
                    (body, guard, route_label)
                }
                RouteSendOutcome::Refused {
                    status,
                    message,
                    raw: text,
                    exhausted,
                    kilo_limit: kilo_addr_limit,
                    route_label,
                    region,
                } => {
                    attempt.route = route_label.clone();
                    if let Some(ref reg) = region
                        && let Some(rt) = attempt.detail.get_mut("route").and_then(Value::as_object_mut)
                    {
                        rt.insert("region".into(), json!(reg));
                    }
                    last = upstream_refusal(status, message);
                    let is_oc_limit =
                        kind == "free" && super::native_routing::unscoped_free_limit(status, &text);
                    let raw_wait = super::native_retry::matching_wait(status, (wait_status, wait));
                    let address_limit = exhausted || kilo_addr_limit;
                    if kind == "free" && status == 429 && (is_oc_limit || exhausted) {
                        super::route_health::explain_limit(&mut last.message, exhausted, request_size,
                            chat["messages"].as_array().map_or(0, Vec::len));
                    }
                    // The client must see the full wait if no eligible backup answers.
                    last.retry_after = raw_wait;
                    attempt.retry_after = last.retry_after;
                    if status == 400 && raw_wait == 0 && reduced_output.is_none()
                        && let Some(next) = super::output_retry::reduced(kind, &model_chat, &text)
                    {
                        // Legacy unrestricted keys count only the final generation
                        // for this internal output correction.
                        if key.metered() {
                            attempt.refused(status, &last.message, &text, true);
                        } else {
                            attempt.record_inner(status, &last.message, Usage::default(), true);
                        }
                        super::output_retry::clamp(&mut model_chat, next);
                        if key.metered() {
                            let names = (model.id.as_str(), model.upstream_id.as_str());
                            bound = match native_allowance::bound(kind, names, model.output, &model_chat, estimate) {
                                Ok(new) => Some(new),
                                Err(message) => return invalid(&message),
                            };
                        }
                        reduced_output = Some(next);
                        route_idx -= 1;
                        continue;
                    }
                    let retry_transient = matches!(status, 502..=504) && retries_left > 0 && raw_wait == 0;
                    attempt.refused(
                        status,
                        &last.message,
                        &text,
                        retry_transient || address_limit || (last.retry_after == 0 && (exhausted || kilo_addr_limit || is_oc_limit)),
                    );
                    if kilo_addr_limit {
                        super::native_route_plan::limit_kilo(candidate_route, now_ms(), raw_wait);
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
                    // On FreeUsageLimit (including clean-exit 429s) with non-core tools, retry once trimmed.
                    if !address_limit && should_trim_tools_on_refusal(
                        exhausted,
                        is_oc_limit,
                        trim_enabled,
                        trimmed_once,
                    ) && let Some(trimmed) = super::native_routing::core_only_chat(&model_chat)
                    {
                        trimmed_once = true;
                        model_chat = trimmed;
                        if matches!(kind, "free" | "opencode") {
                            super::native_tool_guard::apply_opencode_tool_steering(
                                &mut model_chat,
                            );
                        }
                        route_idx -= 1;
                        continue;
                    }
                    // Route type alone does not establish that the refusal is address-scoped.
                    // Give shape-reducing retries (image drop / tool trim) a chance first.
                    if raw_wait > 0 && !address_limit {
                        limited.insert(model.provider_id.clone());
                        log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
                        skipped_models.push(model.id.clone());
                        break;
                    }
                    if exhausted
                        && matches!(kind, "free" | "opencode")
                        && !matches!(
                            candidate_route.as_str(),
                            "psiphon" | "surfshark" | "warp" | "proxy-pool" | "tor"
                        )
                    {
                        let new_spell = super::native_route_plan::mark_free_limit(
                            root, &settings, candidate_route, now_ms(), raw_wait,
                        );
                        log.lock().unwrap_or_else(|e|e.into_inner()).relay_limit(new_spell);
                    }
                    if matches!(status, 400 | 422) {
                        return refusal_response(Some(protocol), &last);
                    }
                    if retry_transient {
                        retries_left -= 1;
                        route_idx -= 1;
                        continue;
                    }
                    if (exhausted || kilo_addr_limit) && route_ids.get(route_idx).is_some_and(|id| super::native_route_plan::may_advance(&settings,config,id,true)) {
                        continue;
                    }
                    if kilo_addr_limit || (exhausted && matches!(kind,"free"|"opencode")) {
                        limited.insert(model.provider_id.clone());
                    }
                    log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
                    skipped_models.push(if chain_header.is_some() {
                        format!("{} ({status})", model.id)
                    } else {
                        model.id.clone()
                    });
                    break;
                }
                RouteSendOutcome::RelayError { status, message, outage } => {
                    attempt.detail["route"]["platformStatus"] = json!(status);
                    // A platform page proves nothing about the model. Never retry
                    // a suspended deployment or debit the client for its error.
                    attempt.record_inner(503, &message, Usage::default(), true);
                    let standby = route_ids.get(route_idx).filter(|id|
                        super::native_route_plan::may_advance(&settings,config,id,false));
                    if let (Some(reason), Some(next)) = (outage, standby) {
                        reason.rest(root, &settings, candidate_route, next, now_ms());
                    }
                    last = Refusal::new(StatusCode::SERVICE_UNAVAILABLE,"route_unavailable",message);
                    if standby.is_some() { continue; }
                    log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
                    skipped_models.push(model.id.clone());
                    break;
                }
                RouteSendOutcome::Failed {
                    message,
                    route_label,
                    region,
                } => {
                    attempt.route = route_label.clone();
                    if let Some(ref reg) = region
                        && let Some(rt) = attempt.detail.get_mut("route").and_then(Value::as_object_mut)
                    {
                        rt.insert("region".into(), json!(reg));
                    }
                    let retrying = retries_left > 0 && route_idx == route_ids.len();
                    if message.starts_with("No eligible") {
                        attempt.record_inner(502,&message,Usage::default(),true);
                    } else {
                        let input = if dispatched && key.metered() { estimate } else { 0 };
                        attempt.record_inner(502, &message, Usage { input, output: 0 }, retrying);
                    }
                    last = upstream_refusal(502, message);
                    if retrying {
                        retries_left -= 1;
                        route_idx -= 1;
                        continue;
                    }
                    if route_ids.get(route_idx).is_some_and(|id| super::native_route_plan::may_advance(&settings,config,id,false)) {
                        continue;
                    }
                    log.lock().unwrap_or_else(|e|e.into_inner()).skip(&model.id,last.status.as_u16(),&last.message);
                    skipped_models.push(model.id.clone());
                    break;
                }
            };
            let upstream = match native_reply::check_buffered_reply(upstream, timeout).await {
                Ok(body) => body,
                Err((status, message)) => {
                    attempt.refused(status.as_u16(), message, "", false);
                    return error_response(Some(protocol), status, "upstream_error", message);
                }
            };
            if kind == "openai" && let Some(next) = reduced_output {
                attempt.learned_output = Some((model.upstream_id.clone(), next));
            }
            // Playground decodes this label. Keep the actual ID in the attempt log.
            let route_header = route_label_header(&settings, &route);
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
                    &route_header,
                    chain_header.as_deref(),
                    &skipped_models,
                    trimmed_once,
                );
            }
            let observer =
                observer.on_end(Box::new(move |ending, usage| attempt.ended(ending, usage)));
            let (reply, _, timed_out) = native_reply::collect_with_deadline(upstream, observer, timeout).await;
            match reply {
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
                        &route_header,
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
                Err(message)
                    if !tool_nudged_once
                        && super::native_tool_guard::is_unpermitted_tool_error(&message) =>
                {
                    tool_nudged_once = true;
                    super::native_tool_guard::apply_tool_retry_nudge(&mut model_chat);
                    route_idx = route_idx.saturating_sub(1);
                    continue;
                }
                Err(message) => {
                    last = upstream_refusal(if timed_out { 504 } else { 502 }, format!("{}: {message}", model.id));
                    break;
                }
            }
        }
    }
    refusal_response(Some(protocol), &last)
}

fn should_trim_tools_on_refusal(
    exhausted: bool,
    is_oc_limit: bool,
    trim_enabled: bool,
    trimmed_once: bool,
) -> bool {
    (exhausted || is_oc_limit) && trim_enabled && !trimmed_once
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_labels_survive_uri_decoding_without_leaking_proxy_urls() {
        let settings = json!({"routes":[
            {"id":"p","name":"A+B Zürich"},
            {"id":"q","name":"https://user:pass@example.invalid"}
        ]});
        assert_eq!(route_label_header(&settings, "p"), "A%2BB%20Z%C3%BCrich");
        assert_eq!(route_label_header(&settings, "q"), "%5Bredacted%5D");
        assert_eq!(route_label_header(&settings, "direct"), "Direct%20connection");
    }

    #[test]
    fn refusal_usage_accepts_zero_and_falls_back_per_counter() {
        let raw = r#"{"usage":{"input_tokens":0,"completion_tokens":-1,"output_tokens":4}}"#;
        assert_eq!(refused_usage(raw, 10), Usage { input: 0, output: 4 });
        assert_eq!(refused_usage("invalid", 10), Usage { input: 10, output: 0 });
    }

    #[test]
    fn preserves_provider_wait_in_client_response() {
        let mut refusal = upstream_refusal(429, "limited".into());
        refusal.retry_after = super::super::native_retry::matching_wait(429, (429, 4343));
        assert_eq!(refusal_response(None, &refusal).headers()[header::RETRY_AFTER], "4343");
        assert_eq!(super::super::native_retry::matching_wait(503, (429, 4343)), 0);
    }

    #[test]
    fn trims_tools_on_clean_opencode_limit_refusal() {
        assert!(should_trim_tools_on_refusal(false, true, true, false));
        assert!(should_trim_tools_on_refusal(true, false, true, false));
        assert!(!should_trim_tools_on_refusal(false, true, true, true));
        assert!(!should_trim_tools_on_refusal(false, true, false, false));
        assert!(!should_trim_tools_on_refusal(false, false, true, false));
    }

}
