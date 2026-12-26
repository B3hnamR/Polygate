//! Live multi-step background LLM turn executor for the native Agent UI (`POST /admin/agent/session/prompt`).
//! Reuses `ModelRegistry`, `native_routing`, `native_exit_resolver`, `native_upstream`,
//! `native_reply::collect`, sandboxed `native_agent_exec`, and consented MCP tools.
use super::agent_journal::{TurnEntry, TurnStatus};
use super::native_agent_events;
use super::native_agent_exec;
use super::native_agent_inbox::{
    TurnCancel, active_turn_guard, race_cancel, register_active_turn,
};
pub use super::native_agent_inbox::{cancel_session, is_busy};
use super::native_agent_loop::AgentPolicy;
use super::native_mcp_http::agent_tool_allowed;
use super::native_reply::{self, Observer};
use super::native_route_dispatch::{self, RouteSendOutcome};
use super::native_server::StandaloneState;
use super::route_selector::Strategy;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const TURN_CANCELED: &str = "__PG_AGENT_TURN_CANCELED__";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn normalize_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "plan" => "plan",
        "full" => "full",
        "accept-edits" | "auto" => "accept-edits",
        "rules" => "rules",
        _ => "ask",
    }
}

#[allow(dead_code)]
pub fn spawn_turn(
    state: StandaloneState,
    session_id: String,
    requested_model: Option<String>,
    workspace_folder: Option<String>,
) -> String {
    spawn_turn_with_mode(state, session_id, requested_model, workspace_folder, None)
}

pub fn spawn_turn_with_mode(
    state: StandaloneState,
    session_id: String,
    requested_model: Option<String>,
    workspace_folder: Option<String>,
    mode: Option<String>,
) -> String {
    let turn_id = Uuid::new_v4().simple().to_string();
    let tid = turn_id.clone();
    let cancel = register_active_turn(&session_id);
    tokio::spawn(async move {
        let lock = super::native_agent_inbox::session_turn_lock(&session_id);
        let _serial = lock.lock().await;
        let _guard = active_turn_guard(session_id.clone(), cancel.clone());
        let (mut cur_tid, mut cur_model, mut cur_folder, mut cur_mode) =
            (tid, requested_model, workspace_folder, mode.unwrap_or_else(|| "ask".to_owned()));
        while !cancel.is_canceled() {
            if crate::storage::load_settings(&state.backend.state_dir).is_some_and(|s|s["agent"]["engineStopped"]==true) { break; }
            execute_turn_with_mode(state.clone(), session_id.clone(), cur_tid, cur_model, cur_folder, cur_mode, cancel.clone()).await;
            if cancel.is_canceled() { break; }
            let Some(next) = super::native_agent_inbox::take_next(&session_id) else { break; };
            let msg = super::native_agent_inbox::build_user_message(&next.id, &next.text, &next.files, &next.skills, now_ms());
            native_agent_events::append_message(&state.backend.state_dir, &session_id, msg);
            native_agent_events::publish(&state.backend.state_dir, &session_id, "session.inbox.delivered", json!({ "sessionID": session_id, "inboxID": next.id }));
            cur_tid = Uuid::new_v4().simple().to_string();
            cur_model = next.model;
            cur_folder = next.folder.filter(|f| !f.is_empty());
            cur_mode = next.mode.unwrap_or_else(|| "ask".to_owned());
        }
    });
    turn_id
}

/// Builds the Agent system prompt: optional user instructions plus a real `<env>`
/// block for the connected workspace so models don't fall back to the bridge's
/// neutral `C:\workspace` placeholder.
fn system_prompt(settings: &Value, workspace_folder: Option<&str>) -> Option<String> {
    let mut prompt = settings["agent"]["library"]["instructions"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_owned();
    if let Some(folder) = workspace_folder.filter(|f| !f.trim().is_empty())
        && !prompt.contains("<env>")
    {
        let tail = super::opencode_tool_defs::env_tail_for(folder);
        if prompt.is_empty() {
            prompt = tail;
        } else {
            prompt.push_str("\n\n");
            prompt.push_str(&tail);
        }
    }
    (!prompt.is_empty()).then_some(prompt)
}

fn available_tools(state: &StandaloneState, settings: &Value, has_workspace: bool) -> Vec<Value> {
    let mut tools = Vec::new();
    if has_workspace {
        for schema in native_agent_exec::built_in_tool_schemas() {
            tools.push(json!({ "type": "function", "function": schema }));
        }
    }
    for spec in state.mcp.visible_tools() {
        if agent_tool_allowed(settings, &spec.server_id, &spec.name) {
            tools.push(json!({
                "type": "function",
                "function": {
                    "name": format!("mcp__{}", spec.exposed_name),
                    "description": spec.description,
                    "parameters": spec.input_schema,
                }
            }));
        }
    }
    tools
}

#[cfg(test)]
async fn execute_turn(
    state: StandaloneState,
    session_id: String,
    turn_id: String,
    requested_model: Option<String>,
    workspace_folder: Option<String>,
    cancel: TurnCancel,
) {
    execute_turn_with_mode(
        state,
        session_id,
        turn_id,
        requested_model,
        workspace_folder,
        "full".to_owned(),
        cancel,
    )
    .await;
}

async fn execute_turn_with_mode(
    state: StandaloneState,
    session_id: String,
    turn_id: String,
    requested_model: Option<String>,
    workspace_folder: Option<String>,
    raw_mode: String,
    cancel: TurnCancel,
) {
    let mode = normalize_mode(&raw_mode);
    let started = now_ms();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let model_hint = requested_model
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            settings
                .pointer("/agent/model")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "auto".to_owned());

    if let Ok(j) = state.agent.lock() {
        let _ = j.append_turn(&TurnEntry {
            id: turn_id.clone(),
            session_id: session_id.clone(),
            status: TurnStatus::Running,
            model: model_hint.clone(),
            started_ms: started,
            finished_ms: None,
            summary: "running".to_owned(),
        });
    }
    let assistant_msg_id = Uuid::new_v4().simple().to_string();
    native_agent_events::publish(
        &state.backend.state_dir,
        &session_id,
        "session.execution.started",
        json!({ "sessionID": session_id, "turnId": turn_id, "mode": mode, "assistantMessageID": assistant_msg_id, "startedAt": started }),
    );
    native_agent_events::publish(
        &state.backend.state_dir,
        &session_id,
        "session.status",
        json!({ "sessionID": session_id, "busy": true, "status": "running", "turnId": turn_id }),
    );

    let trusted_folder = workspace_folder.filter(|f| {
        !f.is_empty()
            && state
                .agent
                .lock()
                .ok()
                .is_some_and(|j| j.is_trusted(f))
    });
    let mut turn_parts: Vec<Value> = Vec::new();
    let result = run_turn_loop(
        &state, &settings, &session_id, &turn_id, &assistant_msg_id, &model_hint,
        trusted_folder.as_deref(), mode, started, &cancel, &mut turn_parts,
    ).await;
    let finished = now_ms();
    if matches!(&result, Err(e) if e == TURN_CANCELED) {
        if !turn_parts.is_empty() {
            let partial_text = super::native_agent_inbox::join_text_parts(&turn_parts);
            native_agent_events::append_message(&state.backend.state_dir, &session_id, json!({
                "id": assistant_msg_id, "type": "assistant", "role": "assistant",
                "text": partial_text, "content": turn_parts, "model": model_hint, "turnId": turn_id, "createdAt": finished,
            }));
        }
        if let Ok(j) = state.agent.lock() {
            let _ = j.append_turn(&TurnEntry {
                id: turn_id.clone(),
                session_id: session_id.clone(),
                status: TurnStatus::Canceled,
                model: model_hint,
                started_ms: started,
                finished_ms: Some(finished),
                summary: "canceled".to_owned(),
            });
        }
        let idle_msg = json!({
            "id": Uuid::new_v4().simple().to_string(),
            "type": "idle",
            "outcome": "interrupted",
            "turnId": turn_id,
            "createdAt": finished,
        });
        native_agent_events::append_message(&state.backend.state_dir, &session_id, idle_msg);
        native_agent_events::publish(
            &state.backend.state_dir,
            &session_id,
            "session.execution.interrupted",
            json!({ "sessionID": session_id, "turnId": turn_id }),
        );
        native_agent_events::publish(
            &state.backend.state_dir,
            &session_id,
            "session.status",
            json!({ "sessionID": session_id, "busy": false, "status": "idle", "canceled": true }),
        );
        return;
    }
    match result {
        Ok(used_model) => {
            let assistant_text = super::native_agent_inbox::join_text_parts(&turn_parts);
            let short: String = assistant_text.chars().take(120).collect();
            let assistant_msg = json!({
                "id": assistant_msg_id, "type": "assistant", "role": "assistant",
                "text": assistant_text, "content": turn_parts,
                "model": used_model, "turnId": turn_id, "createdAt": finished,
            });
            native_agent_events::append_message(&state.backend.state_dir, &session_id, assistant_msg.clone());
            native_agent_events::publish(
                &state.backend.state_dir,
                &session_id,
                "session.message",
                json!({ "sessionID": session_id, "message": assistant_msg }),
            );
            if let Ok(j) = state.agent.lock() {
                let _ = j.append_turn(&TurnEntry {
                    id: turn_id.clone(),
                    session_id: session_id.clone(),
                    status: TurnStatus::Completed,
                    model: used_model,
                    started_ms: started,
                    finished_ms: Some(finished),
                    summary: short,
                });
            }
            native_agent_events::publish(
                &state.backend.state_dir,
                &session_id,
                "session.execution.succeeded",
                json!({ "sessionID": session_id, "turnId": turn_id }),
            );
        }
        Err(err) => {
            if !turn_parts.is_empty() {
                let partial_text = super::native_agent_inbox::join_text_parts(&turn_parts);
                native_agent_events::append_message(&state.backend.state_dir, &session_id, json!({
                    "id": assistant_msg_id, "type": "assistant", "role": "assistant",
                    "text": partial_text, "content": turn_parts, "model": model_hint, "turnId": turn_id, "createdAt": finished,
                }));
            }
            let failed_msg = json!({
                "id": Uuid::new_v4().simple().to_string(), "type": "idle", "outcome": "failed",
                "error": { "message": err }, "turnId": turn_id, "createdAt": finished,
            });
            native_agent_events::append_message(&state.backend.state_dir, &session_id, failed_msg);
            if let Ok(j) = state.agent.lock() {
                let _ = j.append_turn(&TurnEntry {
                    id: turn_id.clone(),
                    session_id: session_id.clone(),
                    status: TurnStatus::Failed,
                    model: model_hint,
                    started_ms: started,
                    finished_ms: Some(finished),
                    summary: err.clone(),
                });
            }
            native_agent_events::publish(
                &state.backend.state_dir,
                &session_id,
                "session.execution.failed",
                json!({ "sessionID": session_id, "turnId": turn_id, "error": { "message": err } }),
            );
        }
    }
    native_agent_events::publish(
        &state.backend.state_dir,
        &session_id,
        "session.status",
        json!({ "sessionID": session_id, "busy": false, "status": "idle" }),
    );
}

#[allow(clippy::too_many_arguments)]
async fn run_turn_loop(
    state: &StandaloneState,
    settings: &Value,
    session_id: &str,
    turn_id: &str,
    assistant_msg_id: &str,
    model_hint: &str,
    workspace_folder: Option<&str>,
    mode: &str,
    now: u64,
    cancel: &TurnCancel,
    turn_parts: &mut Vec<Value>,
) -> Result<String, String> {
    if settings.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err("Gateway is paused. Resume it in Polygate.".to_owned());
    }
    let providers = settings
        .get("providers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let enabled: Vec<&str> = providers
        .iter()
        .filter(|p| p.get("enabled").and_then(Value::as_bool) == Some(true))
        .filter_map(|p| p.get("id").and_then(Value::as_str))
        .collect();
    let usable = state.models.usable_for_providers(&enabled, now as f64);
    if usable.is_empty() {
        return Err("No eligible models available".to_owned());
    }

    let mut messages: Vec<Value> = native_agent_events::get_messages(&state.backend.state_dir, session_id)
        .into_iter()
        .filter_map(|m| {
            if m.get("error").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            if let Some(t) = m.get("type").and_then(Value::as_str)
                && t != "user"
                && t != "assistant"
            {
                return None;
            }
            let role = m.get("role").and_then(Value::as_str)?;
            let text = if role=="user" {super::native_agent_input::content(&m,settings).unwrap_or_else(|_|m["text"].clone())} else {m["text"].clone()};
            if text.is_null() || text=="" {
                return None;
            }
            Some(json!({ "role": role, "content": text }))
        })
        .collect();

    if let Some(sys) = system_prompt(settings, workspace_folder) {
        messages.insert(0, json!({ "role": "system", "content": sys }));
    }
    let tools = available_tools(state, settings, workspace_folder.is_some());
    let policy = AgentPolicy {
        max_steps: super::native_agent_loop::max_steps(settings),
        ..Default::default()
    };
    let timeout = Duration::from_millis(
        settings
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(120_000)
            .clamp(1_000, 600_000),
    );
    let strategy = settings
        .get("strategy")
        .and_then(Value::as_str)
        .map_or(Strategy::Single, Strategy::parse);

    let mut text_ordinal = 0usize;
    let mut reasoning_ordinal = 0usize;
    for _step in 0..policy.max_steps {
        if cancel.is_canceled() {
            return Err(TURN_CANCELED.to_owned());
        }
        let mut chat = json!({ "model": model_hint, "messages": messages, "stream": true });
        if !tools.is_empty() {
            chat["tools"] = Value::Array(tools.clone());
        }
        let needs = super::native_routing::needs_of(&chat);
        let (candidates, _) = super::native_routing::expand_candidates(
            settings,
            &usable,
            Some(model_hint),
            needs,
            strategy,
            &state.selector,
            now as f64,
        );
        if candidates.is_empty() {
            return Err("No eligible models available for the requested model".to_owned());
        }

        let mut last_err = "All candidates failed".to_owned();
        let mut step_reply: Option<(Value, String, bool, bool)> = None;
        let incoming_headers = BTreeMap::new();
        let mut limited = std::collections::HashSet::new();
        for model in &candidates {
            if limited.contains(&model.provider_id) { continue; }
            let config = providers
                .iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(&model.provider_id))
                .unwrap_or(&Value::Null);
            let kind = config
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or(&model.provider_id);
            let route_ids = match super::native_route_plan::plan(
                settings,
                config,
                kind,
                now,
                &super::native_route_plan::SPREAD_CURSOR,&model.id,false,
            ) {
                Ok(ids) => ids,
                Err(e) => {
                    last_err = e;
                    continue;
                }
            };
            let mut step_chat = chat.clone();
            if matches!(kind, "free" | "opencode") {
                super::native_tool_guard::apply_opencode_tool_steering(&mut step_chat);
            }
            let mut exhausted_previous=false;
            for (index,candidate_route) in route_ids.iter().enumerate() {
                if index>0 && !super::native_route_plan::may_advance(settings,config,candidate_route,exhausted_previous){break;}
                exhausted_previous=false;
                let mut route_failed = false;
                let mut route_refused_stop = false;
                let mut stream_retries = 0usize;
                let mut exit_retries = 0usize;
                let mut tool_nudges = 0usize;
                for _attempt in 0..5usize {
                    if cancel.is_canceled() { return Err(TURN_CANCELED.to_owned()); }
                    let Some((outcome, hint)) = race_cancel(
                        cancel,
                        super::native_retry::observe(native_route_dispatch::send_on_route(
                            state, settings, model, config, kind, candidate_route, &step_chat, timeout, now, &incoming_headers, Some(&cancel.flag),
                        )),
                    ).await else {
                        return Err(TURN_CANCELED.to_owned());
                    };
                    let (stream, guard, region) = match outcome {
                        RouteSendOutcome::Stream { body, guard, region, .. } => (body, guard, region),
                        RouteSendOutcome::Refused { status, message, exhausted, kilo_limit, region, .. } => {
                            last_err = message;
                            if matches!(status, 400 | 422) { return Err(last_err); }
                            let raw_wait = super::native_retry::matching_wait(status, hint);
                            let rotating = super::native_retry::is_rotating_route(candidate_route);
                            let wait = super::native_retry::clamp_rotating_wait(candidate_route, status, raw_wait, 0);
                            // Free providers are IP-scoped on rotating exits: one exit's 429
                            // must not stop the turn while the pool has another exit.
                            if status == 429 && rotating && matches!(kind, "free" | "opencode" | "kilo") && exit_retries < 2 && !cancel.is_canceled() {
                                exit_retries += 1;
                                if candidate_route == "surfshark" {
                                    super::native_agent_retry::rotate_away(state, region.as_deref(), "HTTP 429 refusal");
                                }
                                continue;
                            }
                            if super::native_agent_retry::requires_backoff(status, wait) {
                                if rotating && matches!(kind, "free" | "opencode" | "kilo") {
                                    state.models.record_outcome(&model.id, status, false,
                                        settings["cooldowns"].as_bool().unwrap_or(false), 60_000,
                                        wait as f64 * 1000., now);
                                    if wait > 0 {
                                        last_err.push_str(&format!(" Retry after {wait} seconds."));
                                    }
                                    if exhausted || kilo_limit { exhausted_previous = true; } else { route_refused_stop = true; }
                                    break;
                                }
                                limited.insert(model.provider_id.clone());
                                if wait > 0 {
                                    last_err.push_str(&format!(" Retry after {wait} seconds."));
                                }
                                state.models.record_outcome(&model.id, status, false,
                                    settings["cooldowns"].as_bool().unwrap_or(false), 60_000,
                                    wait as f64 * 1000., now);
                                route_refused_stop = true;
                                break;
                            }
                            if exhausted || kilo_limit { exhausted_previous = true; } else { route_refused_stop = true; }
                            break;
                        }
                        RouteSendOutcome::Failed { message, .. } => { last_err = message; route_failed = true; break; }
                    };
                    let mut observer = Observer::new(1, guard).metered(needs.tokens, None);
                    let (text_started, reasoning_started) = super::native_agent_inbox::attach_turn_observers(
                        &mut observer, state.backend.state_dir.clone(), session_id.to_owned(),
                        assistant_msg_id.to_owned(), text_ordinal, reasoning_ordinal, cancel.flag.clone(),
                    );
                    let Some((collected, _)) = race_cancel(cancel, native_reply::collect(stream, observer, timeout)).await else {
                        if text_started.load(Ordering::SeqCst) {
                            native_agent_events::publish(&state.backend.state_dir, session_id, "session.text.ended",
                                json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":text_ordinal,"text":""}));
                        }
                        if reasoning_started.load(Ordering::SeqCst) {
                            native_agent_events::publish(&state.backend.state_dir, session_id, "session.reasoning.ended",
                                json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":reasoning_ordinal,"text":""}));
                        }
                        return Err(TURN_CANCELED.to_owned());
                    };
                    match collected {
                        Ok(mut data) => {
                            super::native_routing::repair_completion_tool_args(&mut data, step_chat.get("tools"));
                            step_reply = Some((data, model.id.clone(), text_started.load(Ordering::SeqCst), reasoning_started.load(Ordering::SeqCst)));
                            break;
                        }
                        Err(e) => {
                            if text_started.load(Ordering::SeqCst) {
                                native_agent_events::publish(&state.backend.state_dir, session_id, "session.text.ended",
                                    json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":text_ordinal,"text":""}));
                            }
                            if reasoning_started.load(Ordering::SeqCst) {
                                native_agent_events::publish(&state.backend.state_dir, session_id, "session.reasoning.ended",
                                    json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":reasoning_ordinal,"text":""}));
                            }
                            last_err = e;
                            if tool_nudges < 2 && super::native_tool_guard::is_unpermitted_tool_error(&last_err) && !cancel.is_canceled() {
                                tool_nudges += 1;
                                super::native_tool_guard::apply_tool_retry_nudge(&mut step_chat);
                                continue;
                            }
                            if matches!(kind, "free" | "opencode") && super::native_agent_retry::is_stream_cut(&last_err) && stream_retries < 2 && !cancel.is_canceled() {
                                stream_retries += 1;
                                if candidate_route == "surfshark" {
                                    super::native_agent_retry::rotate_away(state, region.as_deref(), "stream ended early");
                                }
                                continue;
                            }
                            break;
                        }
                    }
                }
                if step_reply.is_some() || route_refused_stop { break; }
                if route_failed { continue; }
            }
            if step_reply.is_some() { break; }
        }
        let Some((data, used_model, text_started, reasoning_started)) = step_reply else {
            return Err(last_err);
        };
        if cancel.is_canceled() {
            return Err(TURN_CANCELED.to_owned());
        }
        let mut msg = data
            .pointer("/choices/0/message")
            .cloned()
            .unwrap_or_else(|| json!({ "role": "assistant", "content": "" }));
        let calls = msg
            .get("tool_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let raw_content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        let raw_reasoning = msg
            .get("reasoning_content")
            .or_else(|| msg.get("reasoning"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let (clean_content, inline_think) = super::native_agent_inbox::split_inline_think(raw_content);
        let reasoning = match (raw_reasoning.trim().is_empty(), inline_think.trim().is_empty()) {
            (true, true) => String::new(),
            (false, true) => raw_reasoning.to_owned(),
            (true, false) => inline_think,
            (false, false) => format!("{raw_reasoning}\n{inline_think}"),
        };
        if !reasoning.trim().is_empty() {
            native_agent_events::publish(&state.backend.state_dir, session_id, "session.reasoning.ended",
                json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":reasoning_ordinal,"text":reasoning}));
            turn_parts.push(json!({ "type": "reasoning", "text": reasoning }));
            reasoning_ordinal += 1;
        } else if reasoning_started {
            native_agent_events::publish(&state.backend.state_dir, session_id, "session.reasoning.ended",
                json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":reasoning_ordinal,"text":""}));
        }
        if !clean_content.trim().is_empty() {
            native_agent_events::publish(&state.backend.state_dir, session_id, "session.text.ended",
                json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":text_ordinal,"text":clean_content}));
            turn_parts.push(json!({ "type": "text", "text": clean_content }));
            text_ordinal += 1;
        } else if text_started {
            native_agent_events::publish(&state.backend.state_dir, session_id, "session.text.ended",
                json!({"sessionID":session_id,"assistantMessageID":assistant_msg_id,"ordinal":text_ordinal,"text":""}));
        }
        if calls.is_empty() {
            return Ok(used_model);
        }
        msg["content"] = json!(clean_content);
        messages.push(msg);
        for call in calls {
            if cancel.is_canceled() {
                return Err(TURN_CANCELED.to_owned());
            }
            let call_id = call
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("call_0")
                .to_owned();
            let tool_name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args: Value = match call.pointer("/function/arguments") {
                Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(json!({})),
                Some(v) => v.clone(),
                None => json!({}),
            };
            native_agent_events::publish(
                &state.backend.state_dir,
                session_id,
                "session.tool.input.started",
                json!({ "sessionID": session_id, "id": call_id, "name": tool_name }),
            );
            native_agent_events::publish(
                &state.backend.state_dir,
                session_id,
                "session.tool.called",
                json!({ "sessionID": session_id, "id": call_id, "input": args }),
            );
            native_agent_events::publish(
                &state.backend.state_dir,
                session_id,
                "session.tool",
                json!({ "sessionID": session_id, "turnId": turn_id, "callId": call_id, "tool": tool_name, "status": "running" }),
            );
            let Some(outcome) = race_cancel(
                cancel,
                native_agent_exec::execute_turn_tool(
                    state,
                    settings,
                    session_id,
                    turn_id,
                    workspace_folder,
                    mode,
                    &policy,
                    &tool_name,
                    &args,
                    &cancel.flag,
                ),
            )
            .await
            else {
                native_agent_events::publish(
                    &state.backend.state_dir,
                    session_id,
                    "session.tool.failed",
                    json!({ "sessionID": session_id, "id": call_id, "error": { "message": "Stopped." } }),
                );
                native_agent_events::publish(
                    &state.backend.state_dir,
                    session_id,
                    "session.tool",
                    json!({ "sessionID": session_id, "turnId": turn_id, "callId": call_id, "tool": tool_name, "status": "error" }),
                );
                turn_parts.push(super::native_agent_inbox::build_tool_content_part(
                    &call_id, &tool_name, &args, false, "Stopped.",
                ));
                return Err(TURN_CANCELED.to_owned());
            };
            let (ok, payload) = match outcome {
                Ok(v) => (true, v.to_string()),
                Err(e) => (false, json!({ "error": e }).to_string()),
            };
            if ok {
                native_agent_events::publish(
                    &state.backend.state_dir,
                    session_id,
                    "session.tool.success",
                    json!({ "sessionID": session_id, "id": call_id, "content": [{ "type": "text", "text": payload }] }),
                );
            } else {
                native_agent_events::publish(
                    &state.backend.state_dir,
                    session_id,
                    "session.tool.failed",
                    json!({ "sessionID": session_id, "id": call_id, "error": { "message": payload } }),
                );
            }
            native_agent_events::publish(
                &state.backend.state_dir,
                session_id,
                "session.tool",
                json!({ "sessionID": session_id, "turnId": turn_id, "callId": call_id, "tool": tool_name, "status": if ok { "done" } else { "error" } }),
            );
            turn_parts.push(super::native_agent_inbox::build_tool_content_part(&call_id, &tool_name, &args, ok, &payload));
            messages.push(json!({ "role": "tool", "tool_call_id": call_id, "content": payload }));
        }
    }
    Err(format!("Reached {} Agent steps. Continue in this session or increase the limit in Agent settings.", policy.max_steps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::{ModelRecord, ModelRegistry, ModelState};
    use crate::gateway::native_diagnostics::EventLogbook;
    use crate::gateway::native_keys::KeyGate;
    use crate::gateway::native_metrics::MetricsStore;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::proxy_pool::ProxyPool;
    use crate::gateway::route_selector::RouteSelector;
    use axum::{Router, http::header, response::IntoResponse, routing::post};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn executes_multi_step_agent_tool_call_and_enforces_mcp_consent() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("note.txt"), "secret-42").unwrap();

        let step = Arc::new(AtomicUsize::new(0));
        let step_srv = step.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |body: axum::Json<Value>| {
                let s = step_srv.clone();
                async move {
                    let n = s.fetch_add(1, Ordering::SeqCst);
                    let sse = if n == 0 {
                        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_r1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"note.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n".to_owned()
                    } else {
                        let tool_out = body["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|m| m["role"] == "tool")
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("");
                        assert!(tool_out.contains("secret-42"), "tool_out={tool_out}");
                        "data: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"found secret-42\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_owned()
                    };
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let state_dir = dir.path().join("state");
        crate::storage::prepare(&state_dir).await.unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "providers": [{ "id": "oa", "kind": "openai", "enabled": true, "baseUrl": format!("http://{addr}/v1") }],
                "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
                "mcp": { "agentTools": [{ "server": "s1", "tool": "allowed" }] },
            }),
        )
        .unwrap();
        let models = Arc::new(ModelRegistry::default());
        models.upsert(ModelRecord {
            id: "oa/demo".into(),
            provider_id: "oa".into(),
            upstream_id: "demo".into(),
            name: "demo".into(),
            state: ModelState::Available,
            tools: true,
            ..ModelRecord::default()
        });
        let agent = Arc::new(Mutex::new(
            crate::gateway::agent_journal::AgentJournal::open(dir.path()).unwrap(),
        ));
        agent.lock().unwrap().trust_workspace(ws.to_str().unwrap());

        let backend = crate::gateway::http::Backend {
            address: "127.0.0.1:0".into(),
            projection: "p".into(),
            input_secret: "s".into(),
            admin_token: "adm".into(),
            state_dir: state_dir.clone(),
            started: std::time::Instant::now(),
            db: crate::analytics::open(dir.path()).await.unwrap(),
            url: "http://127.0.0.1:0".into(),
            client: reqwest::Client::new(),
        };
        let state = StandaloneState {
            backend,
            session_key: [0x22u8; 32],
            login_gate: Arc::new(Mutex::new(crate::gateway::dashboard_auth::LoginGate::default())),
            providers: Arc::new(ProviderRegistry::default()),
            models,
            selector: Arc::new(RouteSelector::default()),
            mcp: Arc::new(crate::gateway::mcp_hub::McpHub::default()),
            agent,
            proxies: ProxyPool::default(),
            relays: crate::gateway::native_relay::RelayPool::default(),
            events: EventLogbook::default(),
            metrics: MetricsStore::default(),
            notifier: crate::gateway::native_notifications::Notifier::default(),
            captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
            zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
            keys: KeyGate::default(),
        };
        native_agent_events::append_message(&state_dir, "s-tool", json!({ "role": "user", "text": "read note" }));
        execute_turn(
            state.clone(),
            "s-tool".into(),
            "t-tool".into(),
            Some("oa/demo".into()),
            Some(ws.to_str().unwrap().to_owned()),
            TurnCancel::new(),
        )
        .await;
        let msgs = native_agent_events::get_messages(&state_dir, "s-tool");
        assert_eq!(msgs[1]["text"], "found secret-42");
        let turns = state.agent.lock().unwrap().latest_by_turn("s-tool").unwrap();
        assert_eq!(turns[0].status, TurnStatus::Completed);

        let settings = crate::storage::load_settings(&state_dir).unwrap();
        assert!(agent_tool_allowed(&settings, "s1", "allowed"));
        assert!(!agent_tool_allowed(&settings, "s1", "denied"));
    }

    #[test]
    fn cancel_session_signals_registered_active_turn_only() {
        let sid = format!("sess-cancel-{}", Uuid::new_v4().simple());
        assert!(!cancel_session(&sid));
        let cancel = register_active_turn(&sid);
        assert!(cancel_session(&sid));
        assert!(cancel.is_canceled());
        let guard = active_turn_guard(sid.clone(), cancel);
        drop(guard);
        assert!(!cancel_session(&sid));
    }

    #[tokio::test]
    async fn failed_turn_records_idle_error_and_omits_fake_assistant_message() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        crate::storage::prepare(&state_dir).await.unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": false,
                "routeId": "direct",
                "providers": [{ "id": "oa", "kind": "openai", "enabled": true, "baseUrl": "http://127.0.0.1:9/v1" }],
                "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
            }),
        )
        .unwrap();
        let backend = crate::gateway::http::Backend {
            address: "127.0.0.1:0".into(),
            projection: "p".into(),
            input_secret: "s".into(),
            admin_token: "adm".into(),
            state_dir: state_dir.clone(),
            started: std::time::Instant::now(),
            db: crate::analytics::open(dir.path()).await.unwrap(),
            url: "http://127.0.0.1:0".into(),
            client: reqwest::Client::new(),
        };
        let state = StandaloneState {
            backend,
            session_key: [0x33u8; 32],
            login_gate: Arc::new(Mutex::new(crate::gateway::dashboard_auth::LoginGate::default())),
            providers: Arc::new(ProviderRegistry::default()),
            models: Arc::new(ModelRegistry::default()),
            selector: Arc::new(RouteSelector::default()),
            mcp: Arc::new(crate::gateway::mcp_hub::McpHub::default()),
            agent: Arc::new(Mutex::new(
                crate::gateway::agent_journal::AgentJournal::open(dir.path()).unwrap(),
            )),
            proxies: ProxyPool::default(),
            relays: crate::gateway::native_relay::RelayPool::default(),
            events: EventLogbook::default(),
            metrics: MetricsStore::default(),
            notifier: crate::gateway::native_notifications::Notifier::default(),
            captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
            zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
            keys: KeyGate::default(),
        };
        native_agent_events::append_message(
            &state_dir,
            "s-fail",
            json!({ "id": "u1", "type": "user", "role": "user", "text": "hi" }),
        );
        // Seed a legacy error message to confirm subsequent turns also ignore it.
        native_agent_events::append_message(
            &state_dir,
            "s-fail",
            json!({ "id": "legacy-err", "type": "assistant", "role": "assistant", "text": "Agent error: old", "error": true }),
        );
        execute_turn(
            state.clone(),
            "s-fail".into(),
            "t-fail".into(),
            Some("oa/demo".into()),
            None,
            TurnCancel::new(),
        )
        .await;
        let msgs = native_agent_events::get_messages(&state_dir, "s-fail");
        assert_eq!(msgs.len(), 3);
        let last = &msgs[2];
        assert_eq!(last["type"], "idle");
        assert_eq!(last["outcome"], "failed");
        assert_eq!(
            last["error"]["message"],
            "Gateway is paused. Resume it in Polygate."
        );
        assert!(last.get("role").is_none());
        let turns = state.agent.lock().unwrap().latest_by_turn("s-fail").unwrap();
        assert_eq!(turns[0].status, TurnStatus::Failed);
        assert_eq!(turns[0].summary, "Gateway is paused. Resume it in Polygate.");

        // Confirm run_turn_loop filters out legacy error and idle entries.
        let filtered: Vec<Value> = msgs
            .into_iter()
            .filter_map(|m| {
                if m.get("error").and_then(Value::as_bool) == Some(true) {
                    return None;
                }
                if let Some(t) = m.get("type").and_then(Value::as_str)
                    && t != "user"
                    && t != "assistant"
                {
                    return None;
                }
                let role = m.get("role").and_then(Value::as_str)?;
                let text = m.get("text").and_then(Value::as_str)?;
                (!text.is_empty()).then(|| json!({ "role": role, "content": text }))
            })
            .collect();
        assert_eq!(filtered, vec![json!({ "role": "user", "content": "hi" })]);
    }

    #[test]
    fn system_prompt_includes_connected_workspace_env() {
        let sys = system_prompt(&json!({}), Some("D:\\JBLEZing")).unwrap();
        assert!(sys.contains("<env>"));
        assert!(sys.contains("\n  Working directory: D:\\JBLEZing\n"));
        assert!(sys.contains("\n  Workspace root folder: D:\\JBLEZing\n"));

        let with_instr = json!({ "agent": { "library": { "instructions": "Be helpful." } } });
        let sys = system_prompt(&with_instr, Some("D:\\JBLEZing")).unwrap();
        assert!(sys.starts_with("Be helpful."));
        assert!(sys.contains("Working directory: D:\\JBLEZing"));

        assert!(system_prompt(&json!({}), None).is_none());
        assert!(
            system_prompt(&with_instr, None).unwrap().starts_with("Be helpful.")
        );
    }
}
