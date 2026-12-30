//! Sends one normalized chat request to one provider. Every success comes back
//! as an OpenAI chat SSE body, so callers never handle provider-specific shapes.
use super::compatible_exit::Exit;
use super::model_registry::ModelRecord;
use super::native_relay_feedback::Feedback;
use super::native_reply::json_as_stream;
use super::native_server::StandaloneState;
use super::native_tool_guard::ToolGuard;
use super::{kilo_service, native_exit_resolver};
use axum::{
    body::{Body, to_bytes},
    http::header,
};
use reqwest::Method;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

const MAX_ERROR: usize = 64 * 1024;
const MAX_JSON: usize = 32 * 1024 * 1024;

pub(super) enum Sent {
    Stream(Body, Option<ToolGuard>),
    Refused(u16, String),
}

pub(super) struct Target<'a> {
    pub model: &'a ModelRecord,
    /// The provider's saved settings entry, or null.
    pub config: &'a Value,
    pub exit: Exit,
    pub timeout: Duration,
    pub now: u64,
    pub incoming_headers: BTreeMap<String, String>,
}

fn looks_like_sse(text: &str) -> bool {
    let start = text.trim_start();
    ["data:", "event:", ":"]
        .iter()
        .any(|p| start.starts_with(p))
}

pub(super) fn from_text(status: u16, text: String) -> Result<Sent, String> {
    if status >= 400 {
        return Ok(Sent::Refused(status, text));
    }
    let sse = if looks_like_sse(&text) {
        text
    } else {
        json_as_stream(&text)?
    };
    Ok(Sent::Stream(Body::from(sse), None))
}

async fn compatible(
    state: &StandaloneState,
    target: &Target<'_>,
    base: &str,
    body: &Value,
    feedback: &mut Feedback,
) -> Result<Sent, String> {
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let mut request = native_exit_resolver::request_for_exit(
        &state.backend.client,
        &target.exit,
        Method::POST,
        &url,
    )?
    .header(header::ACCEPT, "text/event-stream")
    .json(body);
    let key = target.config["apiKey"].as_str().filter(|k| !k.is_empty());
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    // The limit covers the wait for headers only; the relay times the stream.
    let (client, request) = request.build_split();
    let request = request.map_err(|e| e.without_url().to_string())?;
    super::native_retry::sent(&request, body);
    let response = tokio::time::timeout(target.timeout, client.execute(request))
        .await
        .map_err(|_| "Upstream stopped responding".to_owned())?
        .map_err(|e| e.without_url().to_string())?;
    let status = response.status().as_u16();
    super::native_retry::response_headers(response.headers());
    if let Exit::Relay { url, .. } = &target.exit {
        // Inspect short platform error pages before treating them as provider
        // refusals. Header evidence and marked provider replies take precedence.
        let edge = feedback.capture(response.headers(), status, url);
        if !feedback.runtime && feedback.outage.is_none() && status >= 400 {
            let server = response.headers().get(header::SERVER).and_then(|v|v.to_str().ok()).unwrap_or_default().to_owned();
            let retry = response.headers().get("retry-after").and_then(|v|v.to_str().ok()).map(str::to_owned);
            let limit = if edge.is_err() { Duration::from_secs(2).min(target.timeout) } else { target.timeout };
            let bytes=tokio::time::timeout(limit, to_bytes(Body::from_stream(response.bytes_stream()), MAX_ERROR)).await;
            if let Ok(Ok(data))=&bytes {
                feedback.inspect_page(status,&server,&String::from_utf8_lossy(data))?;
            }
            edge?;
            super::native_retry::received(status,retry.as_deref());
            let bytes=bytes.map_err(|_|"Relay stopped responding")?.map_err(|_|"Unable to read relay error")?;
            return from_text(status,String::from_utf8_lossy(&bytes).into_owned());
        }
        edge?;
    }
    super::native_retry::received(status,response.headers().get("retry-after").and_then(|v|v.to_str().ok()));
    let sse = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    if status < 400 && sse {
        return Ok(Sent::Stream(
            Body::from_stream(response.bytes_stream()),
            None,
        ));
    }
    let text = tokio::time::timeout(target.timeout, response.text())
        .await
        .map_err(|_| "Upstream stopped responding".to_owned())?
        .map_err(|e| e.without_url().to_string())?;
    from_text(status, text)
}

async fn kilo(
    state: &StandaloneState,
    target: &Target<'_>,
    base: &str,
    body: Value,
    feedback: &mut Feedback,
) -> Result<Sent, String> {
    let base = if base.is_empty() {
        kilo_service::KILO_BASE
    } else {
        base
    };
    // A reduced retry needs a new key reservation in native_inference.
    Ok(match compatible(state, target, base, &body, feedback).await? {
        Sent::Refused(status, text) => {
            Sent::Refused(kilo_service::normalize_status(status, &text), text)
        }
        stream => stream,
    })
}

async fn opencode(
    state: &StandaloneState,
    target: &Target<'_>,
    body: Value,
    feedback: &mut Feedback,
) -> Result<Sent, String> {
    let (response, tools, _) = state
        .providers
        .opencode
        .send_model_chat(
            target.exit.clone(),
            "cli",
            "polygate",
            target.incoming_headers.clone(),
            body,
            target.now,
        )
        .await
        .map_err(|status| format!("HTTP {status}"))?;
    let status = response.status().as_u16();
    if let Exit::Relay { url, .. } = &target.exit {
        feedback.capture(response.headers(), status, url)?;
    }
    super::native_retry::received(status,response.headers().get("retry-after").and_then(|v|v.to_str().ok()));
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("json"));
    if status < 400 && !json {
        let guard = ToolGuard::new(tools.allowed_tools);
        return Ok(Sent::Stream(response.into_body(), Some(guard)));
    }
    let limit = if status < 400 { MAX_JSON } else { MAX_ERROR };
    let bytes = to_bytes(response.into_body(), limit)
        .await
        .unwrap_or_default();
    Ok(
        match from_text(status, String::from_utf8_lossy(&bytes).into_owned())? {
            Sent::Stream(body, _) => Sent::Stream(body, Some(ToolGuard::new(tools.allowed_tools))),
            refused => refused,
        },
    )
}

pub(super) async fn send(
    state: &StandaloneState,
    target: Target<'_>,
    body: Value,
) -> Result<Sent, String> {
    // VPN and proxy groups already run their own provider-specific checks.
    send_inner(state, target, body, &mut Feedback::default()).await
}

async fn checked_attempt(
    state: &StandaloneState,
    target: Target<'_>,
    body: Value,
    feedback: &mut Feedback,
) -> Result<Sent, String> {
    let (model, config, now, timeout) = (target.model, target.config, target.now, target.timeout);
    let kind = config["kind"].as_str().unwrap_or(&model.provider_id);
    let exit = target.exit.clone();
    let result = send_inner(state, target, body, feedback).await?;
    if let Sent::Refused(status, raw) = &result
        && kind == "free"
        && super::native_routing::unscoped_free_limit(*status, raw)
    {
        let relay = matches!(exit, Exit::Relay { .. });
        // Relays without an instance header (Netlify/Deno/edge) can still be verified
        // by a canary through the same relay URL; skip the same-instance comparison.
        if !relay || feedback.instance.is_some() || feedback.runtime {
            let original = (relay && feedback.instance.is_some()).then_some(&*feedback);
            let check = super::native_route_test::verify_opencode_exit(
                state, exit, config, &model.provider_id, now, original,
            );
            feedback.confirmed = matches!(
                tokio::time::timeout(timeout.min(Duration::from_secs(5)), Box::pin(check)).await,
                Ok(Some(false))
            );
        }
    }
    Ok(result)
}

fn begin_relay_attempt(feedback: &mut Feedback) {
    *feedback = Feedback::default();
    // A transport failure before headers has no HTTP delivery evidence.
    super::native_retry::received(0, None);
}

#[tokio::test]
async fn relay_retry_before_headers_does_not_inherit_the_previous_response() {
    for previous in [409, 429] {
        let (_, hint) = super::native_retry::observe(async {
            super::native_retry::received(previous, Some("300"));
            let mut feedback = Feedback { confirmed: true, ..Default::default() };
            begin_relay_attempt(&mut feedback);
            assert!(!feedback.confirmed);
        }).await;
        assert_eq!(hint, (0, 0));
    }
}

pub(super) async fn send_with_feedback(
    state: &StandaloneState,
    target: Target<'_>,
    body: Value,
    feedback: &mut Feedback,
) -> Result<Sent, String> {
    let Exit::Relay { url, key, .. } = target.exit.clone() else {
        return Box::pin(checked_attempt(state, target, body, feedback)).await;
    };
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
    let kind = target.config["kind"].as_str().unwrap_or(&target.model.provider_id);
    let mut remaining = settings["relayRotations"]
        .as_u64()
        .unwrap_or(4)
        .min(10) as usize;
    let provider = target.model.provider_id.as_str();
    let mut control_time = Duration::from_secs(6).min(target.timeout);
    loop {
        let exit = Exit::Relay {
            url: url.clone(),
            key: key.clone(),
            avoid: super::native_relay_rotate::avoid_header(provider, &url),
        };
        let attempt = Target {
            model: target.model,
            config: target.config,
            exit,
            timeout: target.timeout,
            now: target.now,
            incoming_headers: target.incoming_headers.clone(),
        };
        begin_relay_attempt(feedback);
        let res = Box::pin(checked_attempt(state, attempt, body.clone(), feedback)).await;
        let retryable = matches!(
            &res,
            Ok(Sent::Refused(st, raw)) if feedback.should_rotate(kind, *st, raw)
        );
        if !retryable {
            return res;
        }
        let started = tokio::time::Instant::now();
        let recovered = tokio::time::timeout(
            control_time,
            super::native_relay_rotate::rotate(
                &state.backend.client, provider, &url, key.as_deref().unwrap_or(""),
                feedback, &mut remaining,
            ),
        ).await.unwrap_or(false);
        control_time = control_time.saturating_sub(started.elapsed());
        if !recovered {
            // A guarded 409 (x-relay-rotate) means this relay instance's address is
            // used up. Keep that evidence so normal failover/backups can run instead
            // of collapsing it into a generic 502.
            if matches!(&res, Ok(Sent::Refused(st,_)) if feedback.local_conflict(*st)) {
                feedback.confirmed = true;
            }
            return res;
        }
    }
}

pub(super) async fn send_inner(
    state: &StandaloneState,
    target: Target<'_>,
    mut body: Value,
    feedback: &mut Feedback,
) -> Result<Sent, String> {
    let upstream = target.model.upstream_id.as_str();
    body["model"] = json!(upstream);
    let kind = target.config["kind"]
        .as_str()
        .unwrap_or(&target.model.provider_id);
    let base = target.config["baseUrl"].as_str().unwrap_or_default();
    let (exit, now, pools) = (&target.exit, target.now, &state.providers);
    let header_val = |name: &str| -> Option<&str> {
        target
            .incoming_headers
            .get(name)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    };
    let affinity = header_val("x-zcode-affinity-scope")
        .or_else(|| header_val("x-session-affinity"))
        .or_else(|| header_val("x-session-id"))
        .or_else(|| header_val("x-conversation-id"));
    let deepai_group = header_val("x-deepai-group").unwrap_or("").trim();
    let freebuff_ws = header_val("x-freebuff-workspace-id").or(affinity);
    match kind {
        "free" => opencode(state, &target, body, feedback).await,
        "opencode" if !base.is_empty() => super::native_opencode_server::complete(state, &target, base, &body).await,
        "opencode" => opencode(state, &target, body, feedback).await,
        "kilo" => kilo(state, &target, base, body, feedback).await,
        "openai" if !base.is_empty() => compatible(state, &target, base, &body, feedback).await,
        "workbuddy" => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            pools
                .workbuddy
                .send_stream_via_exit(
                    exit,
                    affinity,
                    upstream,
                    &body,
                    &settings,
                    target.timeout,
                    now,
                    Some(&state.backend.state_dir),
                )
                .await
        }
        "qwenwork" => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            let is_messages = target.model.api == "anthropic/messages";
            pools
                .qwenwork
                .send_stream_via_exit(
                    exit,
                    affinity,
                    upstream,
                    is_messages,
                    &body,
                    &settings,
                    target.timeout,
                    now,
                    Some(&state.backend.state_dir),
                )
                .await
        }
        "zai" => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            pools
                .zai
                .send_messages_stream_via_exit(
                    exit,
                    affinity,
                    upstream,
                    &body,
                    &settings,
                    target.timeout,
                    now,
                    Some(&state.backend.state_dir),
                )
                .await
        }
        "deepai" => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            let is_responses = target.model.api == "openai-responses";
            pools
                .deepai
                .send_stream_via_exit(
                    exit,
                    deepai_group,affinity,
                    upstream,
                    is_responses,
                    None,
                    &body,
                    &settings,
                    target.timeout,
                    now,
                )
                .await
        }
        "freebuff" => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            if super::native_workspace::active(&settings) {
                let Some(prompt)=super::native_workspace::chat_prompt(&settings,&body)
                    .filter(|_|settings["freebuff"]["workspace"]["model"]==upstream)
                else{return Ok(Sent::Refused(400,"Workspace requires the configured model and one user message".into()))};
                return Ok(match super::native_workspace::start(&state.backend.state_dir,exit,&settings,prompt).await {
                    Ok(turn)=>Sent::Stream(turn.stream(true),None),
                    Err((status,message))=>Sent::Refused(status,message.into()),
                });
            }
            pools
                .freebuff
                .send_stream_via_exit(
                    exit,
                    freebuff_ws,
                    upstream,
                    &body,
                    &settings,
                    target.timeout,
                    now,
                )
                .await
        }
        _ => Err("Unsupported native provider".to_owned()),
    }
}
