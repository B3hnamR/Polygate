//! Native Bun-free HTTP routes for live Agent tool execution, OAuth PKCE start,
//! and validated VPN helper startup (`wireproxy`/`usque`/`psiphon-tunnel-core`).
#![allow(dead_code)]
use super::agent_journal::{TurnEntry, TurnStatus};
use super::native_agent_exec;
use super::native_agent_loop::AgentPolicy;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.map_err(|_| {
        super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "too_large" }),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": "bad_json" }))
    })
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::GET, "/admin/agent/tools") => {
            let mut tools = native_agent_exec::built_in_tool_schemas();
            for t in state.mcp.visible_tools() {
                tools.push(json!({
                    "name": t.exposed_name,
                    "description": t.description,
                    "mcp": true,
                }));
            }
            Some(ok_json(json!({ "tools": tools })))
        }
        (&Method::POST, "/admin/agent/run") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let workspace = val.get("workspace").and_then(Value::as_str).unwrap_or("");
            let session_id = val
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("default");
            let tool = val.get("tool").and_then(Value::as_str).unwrap_or("");
            let args = val.get("args").cloned().unwrap_or_else(|| json!({}));

            let trusted = state
                .agent
                .lock()
                .ok()
                .is_some_and(|j| j.is_trusted(workspace));
            if !trusted {
                return Some(super::direct::json_response(
                    StatusCode::FORBIDDEN,
                    json!({ "error": "workspace_untrusted" }),
                ));
            }

            let turn_id = Uuid::new_v4().simple().to_string();
            let started = now_ms();
            if let Ok(j) = state.agent.lock() {
                let _ = j.append_turn(&TurnEntry {
                    id: turn_id.clone(),
                    session_id: session_id.to_owned(),
                    status: TurnStatus::Running,
                    model: "native-agent".to_owned(),
                    started_ms: started,
                    finished_ms: None,
                    summary: format!("tool:{tool}"),
                });
            }

            let policy = AgentPolicy::default();
            let res = native_agent_exec::execute_tool(
                std::path::Path::new(workspace),
                &policy,
                tool,
                &args,
            )
            .await;
            let finished = now_ms();
            let (status, summary) = match &res {
                Ok(_) => (TurnStatus::Completed, format!("ok:{tool}")),
                Err(e) => (TurnStatus::Failed, e.clone()),
            };
            if let Ok(j) = state.agent.lock() {
                let _ = j.append_turn(&TurnEntry {
                    id: turn_id.clone(),
                    session_id: session_id.to_owned(),
                    status,
                    model: "native-agent".to_owned(),
                    started_ms: started,
                    finished_ms: Some(finished),
                    summary,
                });
            }
            match res {
                Ok(output) => Some(ok_json(
                    json!({ "ok": true, "turnId": turn_id, "output": output }),
                )),
                Err(e) => Some(bad_req(&e)),
            }
        }
        _ if path.starts_with("/admin/agent/") => super::native_agent_ui_routes::try_handle(state, method, path, body).await,
        _ => super::native_ui_dispatch::try_handle(state, method, path, body).await,
    }
}
