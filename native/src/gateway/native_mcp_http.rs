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
    handle_mcp_scoped_post(state, key, headers, "", body).await
}

pub(super) async fn handle_mcp_delete(
    state: &StandaloneState,
    headers: &HeaderMap,
) -> Response {
    let _ = (state, headers);
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::NO_CONTENT;
    resp
}

pub(super) async fn handle_mcp_scoped_post(
    state: &StandaloneState,
    key: &ClientKey,
    headers: &HeaderMap,
    scope: &str,
    body: Body,
) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return rpc_error(Value::Null, -32700, "Payload too large");
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(Value::Null, -32700, "Invalid JSON");
    };
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if settings.pointer("/mcp/enabled").and_then(Value::as_bool) == Some(false) {
        let id = raw.get("id").cloned().unwrap_or(Value::Null);
        return rpc_error(id, -32001, "MCP Hub is disabled");
    }
    if let Value::Array(batch) = raw {
        if batch.is_empty() || batch.len() > 100 {
            return rpc_error(Value::Null, -32600, "A batch must contain 1-100 requests");
        }
        let mut results = Vec::with_capacity(batch.len());
        let mut out_sid: Option<String> = None;
        for item in batch {
            let (resp_val, sid) =
                dispatch_single_rpc(state, key, &settings, headers, scope, item).await;
            if sid.is_some() {
                out_sid = sid;
            }
            if let Some(v) = resp_val {
                results.push(v);
            }
        }
        if results.is_empty() {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::ACCEPTED;
            return resp;
        }
        let mut resp = super::direct::json_response(StatusCode::OK, Value::Array(results));
        if let Some(sid) = out_sid
            && let Ok(hv) = HeaderValue::from_str(&sid)
        {
            resp.headers_mut().insert("mcp-session-id", hv);
        }
        return resp;
    }
    let (resp_val, out_sid) =
        dispatch_single_rpc(state, key, &settings, headers, scope, raw).await;
    match resp_val {
        Some(v) => {
            let mut resp = super::direct::json_response(StatusCode::OK, v);
            if let Some(sid) = out_sid
                && let Ok(hv) = HeaderValue::from_str(&sid)
            {
                resp.headers_mut().insert("mcp-session-id", hv);
            }
            resp
        }
        None => {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::ACCEPTED;
            resp
        }
    }
}

async fn dispatch_single_rpc(
    state: &StandaloneState,
    key: &ClientKey,
    settings: &Value,
    headers: &HeaderMap,
    scope: &str,
    req: Value,
) -> (Option<Value>, Option<String>) {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let permitted = permitted_servers(settings, key);
    let now = now_ms();
    let incoming_sid = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let ok = |res: Value, sid: Option<String>| {
        (Some(json!({ "jsonrpc": "2.0", "id": id, "result": res })), sid)
    };
    let err = |code: i64, msg: &str| {
        (
            Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })),
            None,
        )
    };

    match method {
        "initialize" => {
            let sid = Uuid::new_v4().simple().to_string();
            state.mcp.touch_session(&sid, now);
            ok(
                json!({
                    "protocolVersion": req.pointer("/params/protocolVersion").and_then(Value::as_str)
                        .filter(|v| matches!(*v, "2025-03-26" | "2024-11-05")).unwrap_or("2025-06-18"),
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": if scope.is_empty() {"polygate".to_owned()} else {format!("polygate-{scope}")},
                        "title": if scope.is_empty() {"Polygate MCP hub".to_owned()} else {format!("{scope} via Polygate")},
                        "version": env!("CARGO_PKG_VERSION") },
                    "instructions": if scope.is_empty() {"Use server__tool names from tools/list."} else {"Use the scoped names from tools/list."},
                }),
                Some(sid),
            )
        }
        "notifications/initialized" => {
            if let Some(sid) = incoming_sid.as_deref() {
                state.mcp.touch_session(sid, now);
            }
            (None, incoming_sid)
        }
        "ping" => ok(json!({}), incoming_sid),
        "tools/list" => {
            if let Some(sid) = incoming_sid.as_deref() {
                state.mcp.touch_session(sid, now);
            }
            let mut tools: Vec<Value> = Vec::new();
            if scope.is_empty() || scope == "polygate" {
                for spec in super::native_mcp_builtin::builtin_tool_specs() {
                    if super::native_mcp_builtin::builtin_enabled_for_tool(
                        settings,
                        Some(&key.id),
                        &spec.name,
                    ) && (!key.agent || agent_tool_allowed(settings, "polygate", &spec.name))
                    {
                        tools.push(json!({
                            "name": if scope.is_empty() { spec.exposed_name } else { spec.name },
                            "description": spec.description,
                            "inputSchema": spec.input_schema,
                        }));
                    }
                }
            }
            for t in state.mcp.visible_tools() {
                if !scope.is_empty() && t.server_id != scope {
                    continue;
                }
                if tool_visible_to_key(settings, key, &t.server_id, &t.name, &permitted) {
                    tools.push(json!({
                        "name": if scope.is_empty() { t.exposed_name } else { t.name },
                        "description": t.description,
                        "inputSchema": t.input_schema,
                    }));
                }
            }
            ok(json!({ "tools": tools }), incoming_sid)
        }
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let builtin_name = if scope == "polygate" {
                Some(tool_name)
            } else {
                tool_name.strip_prefix("polygate__")
            };
            if let Some(bn) = builtin_name
                && super::native_mcp_builtin::builtin_tool_specs()
                    .iter()
                    .any(|s| s.name == bn)
                && super::native_mcp_builtin::builtin_enabled_for_tool(
                    settings,
                    Some(&key.id),
                    bn,
                )
                && (!key.agent || agent_tool_allowed(settings, "polygate", bn))
            {
                let res = super::native_mcp_builtin::call_builtin_tool(state, bn, args).await;
                state.mcp.record_call(super::mcp_hub::McpCallLog {
                    ts_ms: now,
                    server_id: "polygate".to_owned(),
                    tool: bn.to_owned(),
                    ok: res.is_ok(),
                    duration_ms: now_ms().saturating_sub(now),
                });
                return match res {
                    Ok(v) => ok(v, incoming_sid),
                    Err(e) => err(-32000, &e),
                };
            }
            let target_exposed = if scope.is_empty() {
                tool_name.to_owned()
            } else {
                format!("{scope}__{tool_name}")
            };
            let Some(spec) = state
                .mcp
                .resolve_tool(&target_exposed)
                .filter(|t| tool_visible_to_key(settings, key, &t.server_id, &t.name, &permitted))
            else {
                return err(-32602, "Tool not found or disabled");
            };
            let result = if let Some(entry) = state.mcp.server_entry(&spec.server_id) {
                if entry.url.as_deref().is_some_and(|u| !u.is_empty()) {
                    super::native_mcp_client::call_http_entry_tool(
                        &state.backend.client,
                        &entry,
                        &spec.name,
                        args,
                    )
                    .await
                } else if entry.command.as_deref().is_some_and(|c| !c.is_empty()) {
                    super::native_mcp_client::stdio_rpc_entry(
                        &entry,
                        "tools/call",
                        json!({ "name": spec.name, "arguments": args }),
                    )
                    .await
                } else {
                    Err("MCP server has no endpoint".to_owned())
                }
            } else {
                Err("MCP server not found".to_owned())
            };
            let ok_flag = result.is_ok();
            state.mcp.record_call(super::mcp_hub::McpCallLog {
                ts_ms: now,
                server_id: spec.server_id.clone(),
                tool: spec.name.clone(),
                ok: ok_flag,
                duration_ms: now_ms().saturating_sub(now),
            });
            match result {
                Ok(val) => ok(val, incoming_sid),
                Err(e) => err(-32000, &e),
            }
        }
        _ => err(-32601, "Method not found"),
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
        let hello: Value = serde_json::from_slice(&axum::body::to_bytes(init.into_body(),65536).await.unwrap()).unwrap();
        assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(hello["result"]["capabilities"]["tools"]["listChanged"], false);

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
