//! Native Bun-free inference for `/v1/chat/completions`, `/v1/messages`,
//! `/v1/responses` and `/v1/completions`. The request is normalized to chat,
//! tried against eligible models, and answered in the client's protocol.
use super::native_diagnostics::LogEvent;
use super::native_metrics::RequestRecord;
use super::native_reply::{self, Ending, Observer, Usage};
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
}

impl Attempt {
    fn refused(self, status: u16, message: &str) {
        self.record(status, message, Usage::default());
    }

    fn ended(self, ending: Ending, usage: Usage) {
        match ending {
            Ending::Complete => self.record(200, "", usage),
            Ending::Failed(message) => self.record(502, &message, usage),
            Ending::Cancelled => self.record(499, "Request cancelled", usage),
        }
    }

    fn record(self, status: u16, error: &str, usage: Usage) {
        let ms = self.clock.elapsed().as_millis() as u64;
        let ok = status < 400;
        // A client that stopped reading says nothing about the model.
        if status != 499 {
            let (models, id) = (&self.state.models, &self.model);
            let note = (!ok).then(|| error.to_owned());
            models.record_probe(id, status, ms, ok, note, self.began);
            models.record_outcome(id, status, false, self.cooldowns, 60_000, 0.0, self.began);
        }
        self.state.events.push(LogEvent {
            ts_ms: self.began,
            level: if ok || status == 499 { "info" } else { "error" }.into(),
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

pub(super) async fn handle(
    state: &StandaloneState,
    protocol: Protocol,
    key_label: &str,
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

    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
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
    let timeout = settings["timeoutMs"].as_u64().unwrap_or(120_000);
    let timeout = Duration::from_millis(timeout.clamp(1_000, 600_000));

    let now = now_ms();
    let usable = state.models.usable_for_providers(&enabled, now as f64);
    let (candidates, _) =
        state
            .selector
            .select_candidates(&usable, strategy, chat["model"].as_str(), now as f64);
    if candidates.is_empty() {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            "No eligible models available",
        );
    }

    let mut last = (502, "All candidates failed".to_owned());
    for model in &candidates {
        let config = providers
            .iter()
            .find(|p| p["id"].as_str() == Some(&model.provider_id))
            .unwrap_or(&Value::Null);
        let resolved = super::native_exit_resolver::resolve_exit(
            &settings,
            config["routeId"].as_str(),
            &state.proxies,
            now,
        );
        let (route, exit) = match resolved {
            Ok(pair) => pair,
            Err(message) => {
                last = (502, message);
                continue;
            }
        };
        let attempt = Attempt {
            state: state.clone(),
            id: uuid::Uuid::new_v4().simple().to_string(),
            model: model.id.clone(),
            provider: model.provider_id.clone(),
            protocol: protocol.label,
            key: key_label.to_owned(),
            route: route.clone(),
            cooldowns,
            began: now_ms(),
            clock: Instant::now(),
        };
        let target = Target {
            model,
            config,
            exit,
            timeout,
            now,
        };
        let (upstream, guard) = match native_upstream::send(state, target, chat.clone()).await {
            Ok(Sent::Stream(body, guard)) => (body, guard),
            Ok(Sent::Refused(status, text)) => {
                last = (status, upstream_error(&model.id, status, &text));
                attempt.refused(status, &last.1);
                continue;
            }
            Err(message) => {
                last = (502, message);
                continue;
            }
        };
        let observer = Observer::new(asked, guard);
        if streaming {
            let on_end = Box::new(move |ending, usage| attempt.ended(ending, usage));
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
        match native_reply::collect(upstream, observer, timeout).await {
            (Ok(mut data), usage) => {
                attempt.ended(Ending::Complete, usage);
                data["model"] = json!(model.id);
                let data = match protocol.format {
                    Some(format) => format.convert(&data, &model.id).unwrap_or(data),
                    None => data,
                };
                return answer(Body::from(data.to_string()), false, &model.id, &route);
            }
            (Err(message), usage) => {
                last = (502, format!("{}: {message}", model.id));
                attempt.ended(Ending::Failed(message), usage);
            }
        }
    }
    let status = StatusCode::from_u16(last.0).unwrap_or(StatusCode::BAD_GATEWAY);
    refuse(status, "upstream_error", &last.1)
}
