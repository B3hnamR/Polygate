//! Live background LLM turn executor for the native Agent UI (`POST /admin/agent/session/prompt`).
//! Reuses the gateway's `ModelRegistry`, `native_routing`, `native_exit_resolver`,
//! `native_upstream`, and `native_reply::collect` to answer prompts and emit SSE events.
use super::agent_journal::{TurnEntry, TurnStatus};
use super::native_agent_events;
use super::native_reply::{self, Observer};
use super::native_server::StandaloneState;
use super::native_upstream::{self, Sent, Target};
use super::route_selector::Strategy;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn spawn_turn(
    state: StandaloneState,
    session_id: String,
    requested_model: Option<String>,
) -> String {
    let turn_id = Uuid::new_v4().simple().to_string();
    let tid = turn_id.clone();
    tokio::spawn(async move {
        execute_turn(state, session_id, tid, requested_model).await;
    });
    turn_id
}

async fn execute_turn(
    state: StandaloneState,
    session_id: String,
    turn_id: String,
    requested_model: Option<String>,
) {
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
    native_agent_events::publish(
        &state.backend.state_dir,
        &session_id,
        "session.status",
        json!({ "sessionID": session_id, "busy": true, "status": "running", "turnId": turn_id }),
    );

    let result = run_model_call(&state, &settings, &session_id, &model_hint, started).await;
    let finished = now_ms();
    let (status, summary, assistant_text, used_model) = match result {
        Ok((text, m)) => {
            let short: String = text.chars().take(120).collect();
            (TurnStatus::Completed, short, text, m)
        }
        Err(err) => (
            TurnStatus::Failed,
            err.clone(),
            format!("Agent error: {err}"),
            model_hint.clone(),
        ),
    };

    let msg_id = Uuid::new_v4().simple().to_string();
    let assistant_msg = json!({
        "id": msg_id,
        "role": "assistant",
        "text": assistant_text,
        "model": used_model,
        "turnId": turn_id,
        "error": matches!(status, TurnStatus::Failed),
        "createdAt": finished,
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
            id: turn_id,
            session_id: session_id.clone(),
            status,
            model: used_model,
            started_ms: started,
            finished_ms: Some(finished),
            summary,
        });
    }
    native_agent_events::publish(
        &state.backend.state_dir,
        &session_id,
        "session.status",
        json!({ "sessionID": session_id, "busy": false, "status": "idle" }),
    );
}

async fn run_model_call(
    state: &StandaloneState,
    settings: &Value,
    session_id: &str,
    model_hint: &str,
    now: u64,
) -> Result<(String, String), String> {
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
    let messages: Vec<Value> = native_agent_events::get_messages(&state.backend.state_dir, session_id)
        .into_iter()
        .filter_map(|m| {
            let role = m.get("role").and_then(Value::as_str)?;
            let text = m.get("text").and_then(Value::as_str)?;
            if text.is_empty() {
                return None;
            }
            Some(json!({ "role": role, "content": text }))
        })
        .collect();
    let chat = json!({ "model": model_hint, "messages": messages, "stream": true });
    let needs = super::native_routing::needs_of(&chat);
    let strategy = settings
        .get("strategy")
        .and_then(Value::as_str)
        .map_or(Strategy::Single, Strategy::parse);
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
    let timeout = Duration::from_millis(
        settings
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(120_000)
            .clamp(1_000, 600_000),
    );
    let mut last_err = "All candidates failed".to_owned();
    for model in &candidates {
        let config = providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(&model.provider_id))
            .unwrap_or(&Value::Null);
        let (_, exit) = match super::native_exit_resolver::resolve_exit(
            settings,
            config.get("routeId").and_then(Value::as_str),
            &state.proxies,
            now,
        ) {
            Ok(pair) => pair,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let target = Target {
            model,
            config,
            exit,
            timeout,
            now,
        };
        let (stream, guard) = match native_upstream::send(state, target, chat.clone()).await {
            Ok(Sent::Stream(body, guard)) => (body, guard),
            Ok(Sent::Refused(st, text)) => {
                last_err = format!("{} HTTP {st}: {}", model.id, text.chars().take(200).collect::<String>());
                continue;
            }
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let observer = Observer::new(1, guard).metered(needs.tokens, None);
        match native_reply::collect(stream, observer, timeout).await.0 {
            Ok(data) => {
                let text = data
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                return Ok((text, model.id.clone()));
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    Err(last_err)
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
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn executes_live_agent_turn_and_records_completion() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async move {
                let sse = "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"agent-ok\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        crate::storage::prepare(&state_dir).await.unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "providers": [{ "id": "oa", "kind": "openai", "enabled": true, "baseUrl": format!("http://{addr}/v1") }],
                "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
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
        native_agent_events::append_message(&state_dir, "s-live", json!({ "role": "user", "text": "ping" }));
        execute_turn(state.clone(), "s-live".into(), "t-live".into(), Some("oa/demo".into())).await;
        let msgs = native_agent_events::get_messages(&state_dir, "s-live");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["text"], "agent-ok");
        let turns = state.agent.lock().unwrap().latest_by_turn("s-live").unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].status, TurnStatus::Completed);
    }
}
