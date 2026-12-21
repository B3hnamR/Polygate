//! Native Bun-free HTTP routes for live Agent tool execution, OAuth PKCE start,
//! and validated VPN helper startup (`wireproxy`/`usque`/`psiphon-tunnel-core`).
#![allow(dead_code)]
use super::agent_journal::{TurnEntry, TurnStatus};
use super::native_agent_exec;
use super::native_agent_loop::AgentPolicy;
use super::native_oauth;
use super::native_server::StandaloneState;
use super::vpn_config;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::path::PathBuf;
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
        (&Method::POST, "/admin/oauth/start") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let callback_path = val
                .get("callbackPath")
                .and_then(Value::as_str)
                .unwrap_or("/callback");
            let Ok(pkce) = native_oauth::generate_pkce() else {
                return Some(bad_req("pkce_failed"));
            };
            match native_oauth::start_loopback_callback(pkce.state.clone(), callback_path).await {
                Ok((redirect_url, _rx)) => Some(ok_json(json!({
                    "ok": true,
                    "redirectUrl": redirect_url,
                    "challenge": pkce.challenge,
                    "state": pkce.state,
                }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/vpn/start") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let kind = val.get("kind").and_then(Value::as_str).unwrap_or("");
            let executable = val.get("executable").and_then(Value::as_str).unwrap_or("");
            let port = val.get("socksPort").and_then(Value::as_u64).unwrap_or(0) as u16;
            let cfg_path = val.get("configPath").and_then(Value::as_str).unwrap_or("");

            let (sup, args) = match kind {
                "warp" => match vpn_config::build_usque_args(cfg_path, port) {
                    Ok(a) => (&state.providers.warp, a),
                    Err(e) => return Some(bad_req(e)),
                },
                "psiphon" => {
                    if vpn_config::build_psiphon_config(
                        port,
                        val.get("region").and_then(Value::as_str),
                        cfg_path,
                    )
                    .is_err()
                    {
                        return Some(bad_req("invalid_psiphon_config"));
                    }
                    (
                        &state.providers.psiphon,
                        vec!["-config".to_owned(), cfg_path.to_owned()],
                    )
                }
                "surfshark" => {
                    if port < 1024 {
                        return Some(bad_req("invalid_port"));
                    }
                    (
                        &state.providers.surfshark,
                        vec!["-c".to_owned(), cfg_path.to_owned()],
                    )
                }
                _ => return Some(bad_req("unknown_vpn")),
            };
            match sup.start(&PathBuf::from(executable), &args) {
                Ok(pid) => Some(ok_json(json!({ "ok": true, "pid": pid }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        _ => {
            if path.starts_with("/admin/agent/") {
                return super::native_agent_ui_routes::try_handle(state, method, path, body).await;
            }
            let bytes = match axum::body::to_bytes(body, 2 * 1024 * 1024).await {
                Ok(b) => b,
                Err(_) => return None,
            };
            if let Some(resp) = super::native_core_ui_routes::try_handle(
                state,
                method,
                path,
                Body::from(bytes.clone()),
            )
            .await
            {
                return Some(resp);
            }
            super::native_provider_ui_routes::try_handle(state, method, path, Body::from(bytes))
                .await
        }
    }
}
