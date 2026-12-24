//! Native Bun-free `/mcp` JSON-RPC HTTP endpoint backed by `McpHub`.
//! Handles `initialize`, `ping`, `tools/list`, and `tools/call` with `Mcp-Session-Id`
//! tracking, disabled-tool enforcement, and bounded call logging.
#![allow(dead_code)]
use super::native_keys::ClientKey;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, StatusCode},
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

fn rpc_result(id: Value, result: Value, session_id: Option<&str>) -> Response {
    let mut resp = super::direct::json_response(
        StatusCode::OK,
        json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    );
    if let Some(sid) = session_id
        && let Ok(hv) = HeaderValue::from_str(sid)
    {
        resp.headers_mut().insert("mcp-session-id", hv);
    }
    resp
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    super::direct::json_response(
        StatusCode::OK,
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    )
}

/// Servers and exact tools this key may use. An empty `keys` list on a server
/// means every non-agent key. The agent's own key requires explicit per-tool
/// consent in `settings.mcp.agentTools` (or `settings.agent.mcpTools`).
fn permitted_servers(settings: &Value, key: &ClientKey) -> impl Fn(&str) -> bool {
    let closed: Vec<String> = settings["mcp"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| {
            s["keys"]
                .as_array()
                .is_some_and(|keys| !keys.is_empty() && !keys.iter().any(|id| *id == key.id))
        })
        .filter_map(|s| s["id"].as_str().map(str::to_owned))
        .collect();
    move |id| !closed.iter().any(|c| c == id)
}

pub(super) fn agent_tool_allowed(settings: &Value, server_id: &str, tool_name: &str) -> bool {
    let lists = [
        settings.pointer("/mcp/agentTools"),
        settings.pointer("/agent/mcpTools"),
    ];
    let exposed = format!("{server_id}__{tool_name}");
    for list in lists.into_iter().flatten() {
        if let Some(arr) = list.as_array() {
            for entry in arr {
                if let Some(s) = entry.as_str()
                    && (s == exposed || s == tool_name)
                {
                    return true;
                }
                if entry.get("server").and_then(Value::as_str) == Some(server_id)
                    && entry.get("tool").and_then(Value::as_str) == Some(tool_name)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn tool_visible_to_key(
    settings: &Value,
    key: &ClientKey,
    server_id: &str,
    tool_name: &str,
    server_ok: &dyn Fn(&str) -> bool,
) -> bool {
    server_ok(server_id) && (!key.agent || agent_tool_allowed(settings, server_id, tool_name))
}

pub(super) async fn handle_mcp_post(
    state: &StandaloneState,
    key: &ClientKey,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, 1024 * 1024).await else {
        return rpc_error(Value::Null, -32700, "Payload too large");
    };
    let Ok(req) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(Value::Null, -32700, "Invalid JSON");
    };
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if settings.pointer("/mcp/enabled").and_then(Value::as_bool) == Some(false) {
        return rpc_error(id, -32001, "MCP Hub is disabled");
    }
    let permitted = permitted_servers(&settings, key);
    let now = now_ms();
    let incoming_sid = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    match method {
        "initialize" => {
            let sid = Uuid::new_v4().simple().to_string();
            state.mcp.touch_session(&sid, now);
            rpc_result(
                id,
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": { "name": "polygate", "version": env!("CARGO_PKG_VERSION") },
                }),
                Some(&sid),
            )
        }
        "notifications/initialized" => {
            if let Some(sid) = incoming_sid.as_deref() {
                state.mcp.touch_session(sid, now);
            }
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::ACCEPTED;
            resp
        }
        "ping" => rpc_result(id, json!({}), incoming_sid.as_deref()),
        "tools/list" => {
            if let Some(sid) = incoming_sid.as_deref() {
                state.mcp.touch_session(sid, now);
            }
            let tools: Vec<Value> = state
                .mcp
                .visible_tools()
                .into_iter()
                .filter(|t| tool_visible_to_key(&settings, key, &t.server_id, &t.name, &permitted))
                .map(|t| {
                    json!({
                        "name": t.exposed_name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                    })
                })
                .collect();
            rpc_result(id, json!({ "tools": tools }), incoming_sid.as_deref())
        }
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let Some(spec) = state
                .mcp
                .resolve_tool(tool_name)
                .filter(|t| tool_visible_to_key(&settings, key, &t.server_id, &t.name, &permitted))
            else {
                return rpc_error(id, -32602, "Tool not found or disabled");
            };
            let result = if let Some(url) = state.mcp.server_url(&spec.server_id) {
                super::native_mcp_client::call_http_tool(
                    &state.backend.client,
                    &url,
                    &spec.name,
                    args,
                )
                .await
            } else if let Some(entry) = state
                .mcp
                .server_entry(&spec.server_id)
                .filter(|e| e.command.as_deref().is_some_and(|c| !c.is_empty()))
            {
                let cmd = entry.command.unwrap_or_default();
                super::native_mcp_client::stdio_rpc(
                    &cmd,
                    &entry.args,
                    "tools/call",
                    json!({ "name": spec.name, "arguments": args }),
                )
                .await
            } else {
                Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Dispatched native MCP tool {}", spec.exposed_name)
                    }],
                    "isError": false,
                }))
            };
            let ok = result.is_ok();
            state.mcp.record_call(super::mcp_hub::McpCallLog {
                ts_ms: now,
                server_id: spec.server_id.clone(),
                tool: spec.name.clone(),
                ok,
                duration_ms: now_ms().saturating_sub(now),
            });
            match result {
                Ok(val) => rpc_result(id, val, incoming_sid.as_deref()),
                Err(err) => rpc_error(id, -32000, &err),
            }
        }
        _ => rpc_error(id, -32601, "Method not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::agent_journal::AgentJournal;
    use crate::gateway::dashboard_auth::LoginGate;
    use crate::gateway::http::Backend;
    use crate::gateway::mcp_hub::{McpHub, McpServerEntry, McpToolSpec};
    use crate::gateway::model_registry::ModelRegistry;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::route_selector::RouteSelector;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    #[tokio::test]
    async fn handles_mcp_initialize_list_and_disabled_tool_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let mcp = Arc::new(McpHub::default());
        mcp.upsert_server(McpServerEntry {
            id: "fs".into(),
            name: "Files".into(),
            enabled: true,
            url: None,
            command: Some("mcp-fs".into()),
            disabled_tools: vec!["rm".into()],
            ..Default::default()
        });
        mcp.set_server_tools(
            "fs",
            vec![
                McpToolSpec {
                    server_id: "fs".into(),
                    name: "read".into(),
                    exposed_name: "fs__read".into(),
                    description: "Read".into(),
                    input_schema: json!({"type":"object"}),
                },
                McpToolSpec {
                    server_id: "fs".into(),
                    name: "rm".into(),
                    exposed_name: "fs__rm".into(),
                    description: "Remove".into(),
                    input_schema: json!({"type":"object"}),
                },
            ],
        );
        let state = StandaloneState {
            backend: Backend {
                address: "127.0.0.1:0".into(),
                input_secret: "s".into(),
                projection: "p".into(),
                admin_token: "adm".into(),
                state_dir: dir.path().to_path_buf(),
                started: Instant::now(),
                db,
                url: "http://127.0.0.1:1".into(),
                client: reqwest::Client::new(),
            },
            session_key: [1u8; 32],
            login_gate: Arc::new(Mutex::new(LoginGate::default())),
            models: Arc::new(ModelRegistry::default()),
            selector: Arc::new(RouteSelector::default()),
            providers: Arc::new(ProviderRegistry::default()),
            mcp,
            agent: Arc::new(Mutex::new(AgentJournal::open(dir.path()).unwrap())),
            events: crate::gateway::native_diagnostics::EventLogbook::default(),
            metrics: crate::gateway::native_metrics::MetricsStore::default(),
            notifier: crate::gateway::native_notifications::Notifier::default(),
            proxies: crate::gateway::proxy_pool::ProxyPool::default(),
            relays: crate::gateway::native_relay::RelayPool::default(),
            captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
            zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
            keys: Default::default(),
        };
        let key = ClientKey::read(&json!({ "id": "k1" }));

        let init = handle_mcp_post(
            &state,
            &key,
            &HeaderMap::new(),
            Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#),
        )
        .await;
        assert_eq!(init.status(), StatusCode::OK);
        let sid = init.headers()["mcp-session-id"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(!sid.is_empty());

        let mut hdrs = HeaderMap::new();
        hdrs.insert("mcp-session-id", HeaderValue::from_str(&sid).unwrap());
        let list = handle_mcp_post(
            &state,
            &key,
            &hdrs,
            Body::from(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#),
        )
        .await;
        let list_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(list.into_body(), 1024 * 64)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(list_json["result"]["tools"].as_array().unwrap().len(), 1);
        assert_eq!(list_json["result"]["tools"][0]["name"], "fs__read");

        let blocked = handle_mcp_post(
            &state,
            &key,
            &hdrs,
            Body::from(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"fs__rm"}}"#,
            ),
        )
        .await;
        let blk_json: Value = serde_json::from_slice(
            &axum::body::to_bytes(blocked.into_body(), 1024 * 64)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(blk_json["error"]["code"], -32602);

        let settings = json!({ "mcp": { "servers": [
            { "id": "fs", "keys": ["other"] }, { "id": "web", "keys": [] }
        ] } });
        let permitted = permitted_servers(&settings, &key);
        assert!(!permitted("fs") && permitted("web") && permitted("new"));
        let agent = ClientKey::read(&json!({ "id": "other", "agent": true }));
        let agent_ok = permitted_servers(&settings, &agent);
        assert!(!tool_visible_to_key(&settings, &agent, "fs", "read", &agent_ok));
        let consented = json!({ "mcp": {
            "servers": [{ "id": "fs", "keys": ["other"] }, { "id": "web", "keys": [] }],
            "agentTools": [{ "server": "fs", "tool": "read" }]
        } });
        let consented_ok = permitted_servers(&consented, &agent);
        assert!(tool_visible_to_key(&consented, &agent, "fs", "read", &consented_ok));
        assert!(!tool_visible_to_key(&consented, &agent, "fs", "rm", &consented_ok));
    }
}
