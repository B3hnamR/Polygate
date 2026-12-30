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
        StatusCode::BAD_REQUEST,
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    )
}

// Compare the saved authorization and connection with the loaded tool registry.
// Removal or replacement in either place must fail closed during synchronization.
fn permitted(
    settings: &Value,
    key: &ClientKey,
    entry: &super::mcp_hub::McpServerEntry,
    tool: &str,
) -> bool {
    use super::mcp_hub::McpServerEntry;
    let mut matching = settings["mcp"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["id"] == entry.id);
    let Some(server) = matching.next() else {
        return false;
    };
    let Ok(saved) = serde_json::from_value::<McpServerEntry>(server.clone()) else {
        return false;
    };
    matching.next().is_none()
        && settings["mcp"]["enabled"] != false
        && entry.enabled
        && saved.enabled
        && (saved.keys.is_empty() || saved.keys.contains(&key.id))
        && (entry.keys.is_empty() || entry.keys.contains(&key.id))
        && !saved
            .disabled_tools
            .iter()
            .chain(&entry.disabled_tools)
            .any(|t| t == tool)
        && saved.url == entry.url
        && saved.headers == entry.headers
        && saved.route_id == entry.route_id
        && saved.command == entry.command
        && saved.args == entry.args
        && saved.env == entry.env
        && saved.cwd == entry.cwd
}

pub(super) async fn handle_mcp_post(
    state: &StandaloneState,
    key: &ClientKey,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    handle_mcp_scoped_post(state, key, headers, "", body).await
}

pub(super) async fn handle_mcp_delete(state: &StandaloneState, headers: &HeaderMap) -> Response {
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
    let identities = state.mcp.identities();
    let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return rpc_error(Value::Null, -32700, "Payload too large");
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(Value::Null, -32700, "Invalid JSON");
    };
    if let Value::Array(batch) = raw {
        if batch.is_empty() || batch.len() > 100 {
            return rpc_error(Value::Null, -32600, "A batch must contain 1-100 requests");
        }
        let mut results = Vec::with_capacity(batch.len());
        let mut out_sid: Option<String> = None;
        for item in batch {
            let (resp_val, sid) = dispatch_single_rpc(state, key, &identities, headers, scope, item).await;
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
    let (resp_val, out_sid) = dispatch_single_rpc(state, key, &identities, headers, scope, raw).await;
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

/// Re-read authority after the request body and between batch items.
fn live_settings(state: &StandaloneState, key: &ClientKey) -> Option<Value> {
    let root = &state.backend.state_dir;
    let settings = crate::storage::load_settings(root)?;
    let renewed = state.keys.renew_saved(root, &settings, key).ok()?;
    if renewed.id != key.id {
        return None;
    }
    (settings["mcp"]["enabled"] != false).then_some(settings)
}

async fn dispatch_single_rpc(
    state: &StandaloneState,
    key: &ClientKey,
    identities: &super::mcp_hub::ServerIdentities,
    headers: &HeaderMap,
    scope: &str,
    req: Value,
) -> (Option<Value>, Option<String>) {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

    // Only structurally valid notifications may be silently acknowledged.
    let valid = req["jsonrpc"] == "2.0" && !method.is_empty();
    if valid && id.is_null() && method != "notifications/initialized" {
        return (None, None);
    }
    let now = now_ms();
    let incoming_sid = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let ok = |res: Value, sid: Option<String>| {
        (
            Some(json!({ "jsonrpc": "2.0", "id": id, "result": res })),
            sid,
        )
    };
    let err = |code: i64, msg: &str| {
        (
            Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })),
            None,
        )
    };

    if !valid {
        return err(-32600, "Invalid JSON-RPC request");
    }
    let Some(ref settings) = live_settings(state, key) else {
        return err(-32602, "MCP access changed or the hub is disabled");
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
                    ) {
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
                if state
                    .mcp
                    .admitted_server(identities, &t.server_id)
                    .is_some_and(|entry| permitted(settings, key, &entry, &t.name))
                {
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
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let builtin_name = if scope == "polygate" {
                Some(tool_name)
            } else {
                tool_name.strip_prefix("polygate__")
            };
            if let Some(bn) = builtin_name
                && super::native_mcp_builtin::builtin_tool_specs()
                    .iter()
                    .any(|s| s.name == bn)
                && super::native_mcp_builtin::builtin_enabled_for_tool(settings, Some(&key.id), bn)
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
                    Err(e) => ok(json!({"isError":true,"content":[{"type":"text","text":e}]}), incoming_sid),
                };
            }
            let resolved = if scope.is_empty() {
                state.mcp.resolve_tool(tool_name)
            } else {
                state.mcp.visible_tools().into_iter()
                    .find(|t| t.server_id == scope && t.name == tool_name)
            };
            let Some(spec) = resolved else {
                return err(-32602, "Tool not found or disabled");
            };
            let result = if let Some(entry) = state.mcp.admitted_server(identities, &spec.server_id) {
                if !permitted(settings, key, &entry, &spec.name) {
                    return err(-32602, "Tool not found or disabled");
                }
                if let Some(url) = entry.url.as_deref().filter(|u| !u.is_empty()) {
                    let pin = entry.route_id.as_deref().unwrap_or_default();
                    let client = match super::mcp_exit::routed(
                        &state.backend.client,
                        settings,
                        pin,
                        &state.proxies,
                    ) {
                        Ok(client) => client,
                        Err(message) => return err(-32000, &message),
                    };
                    let Some(mut changed) = state.mcp.watch_call(&entry) else {
                        return err(-32602, "MCP server changed");
                    };
                    let mut revoked = false;
                    let result = tokio::select! {
                        biased;
                        _ = changed.changed() => return err(-32602, "MCP server changed"),
                        reply = super::native_mcp_client::checked_rpc(
                        &client,
                        url,
                        &entry.headers,
                        entry.timeout_sec.unwrap_or(60),
                        "tools/call",
                        json!({"name":spec.name,"arguments":args}),
                        || {
                            let denied = || "MCP access changed during initialization".to_owned();
                            revoked = true;
                            let current = live_settings(state, key).ok_or_else(denied)?;
                            let latest =
                                state.mcp.admitted_server(identities, &spec.server_id).ok_or_else(denied)?;
                            if !permitted(&current, key, &latest, &spec.name)
                                || !latest.enabled
                                || latest.url != entry.url
                                || latest.headers != entry.headers
                                || latest.route_id != entry.route_id
                                || latest.disabled_tools.contains(&spec.name)
                                || latest.keys != entry.keys
                                || !super::mcp_exit::same_route(settings, &current, pin)
                            {
                                return Err(denied());
                            }
                            revoked = false;
                            Ok(())
                        },
                    ) => reply,
                    };
                    if revoked {
                        return err(-32602, "MCP access changed during initialization");
                    }
                    result
                } else {
                    super::native_mcp_client::call_entry_tool(
                        &state.backend.client,
                        &entry,
                        &spec.name,
                        args,
                    )
                    .await
                }
            } else {
                return err(-32602, "Tool not found or disabled");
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
pub(super) mod tests {
    use super::*;
    use crate::gateway::dashboard_auth::LoginGate;
    use crate::gateway::http::Backend;
    use crate::gateway::mcp_hub::{McpHub, McpServerEntry, McpToolSpec};
    use crate::gateway::model_registry::ModelRegistry;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::route_selector::RouteSelector;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    pub(super) fn seed_tools(mcp: &McpHub) {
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
    }

    pub(in crate::gateway) async fn fixture() -> (tempfile::TempDir, StandaloneState, ClientKey, Value) {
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
        seed_tools(&mcp);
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
            events: crate::gateway::native_diagnostics::EventLogbook::default(),
            metrics: crate::gateway::native_metrics::MetricsStore::default(),
            notifier: crate::gateway::native_notifications::Notifier::default(),
            proxies: crate::gateway::proxy_pool::ProxyPool::default(),
            relays: crate::gateway::native_relay::RelayPool::default(),
            captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
            zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
            keys: Default::default(),
        };
        std::fs::write(dir.path().join("vault.key"), [0x76; 32]).unwrap();
        let saved_key = json!({"id":"k1","value":"pg-fixture","enabled":true});
        let baseline = json!({"providers":[],"keys":[saved_key],"mcp":{"enabled":true,"builtin":false,"servers":[state.mcp.server_entry("fs").unwrap()]}});
        crate::storage::save_settings(dir.path(), baseline.clone()).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "pg-fixture".parse().unwrap());
        let key = state.keys.authorize(dir.path(), &headers, false).unwrap();

        (dir, state, key, baseline)
    }

    #[tokio::test]
    async fn handles_mcp_initialize_list_and_disabled_tool_rejection() {
        let (dir, state, key, baseline) = fixture().await;
        let saved_key = baseline["keys"][0].clone();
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
        let hello: Value =
            serde_json::from_slice(&axum::body::to_bytes(init.into_body(), 65536).await.unwrap())
                .unwrap();
        assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(
            hello["result"]["capabilities"]["tools"]["listChanged"],
            false
        );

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

        // Change the saved key while the request body is still being read.
        for patch in [
            json!({"keys":[]}),
            json!({"keys":[{"id":"other","value":"pg-fixture","enabled":true}]}),
            json!({"keys":[{"id":"k1","value":"changed","enabled":true}]}),
            json!({"keys":[{"id":"k1","value":"pg-fixture","enabled":false}]}),
            json!({"keys":[{"id":"k1","value":"pg-fixture","enabled":true,"expiresAt":1}]}),
            json!({"keys":[saved_key],"mcp":{"enabled":false}}),
        ] {
            let root = dir.path().to_owned();
            let input = Body::from_stream(futures_util::stream::once(async move {
                let mut patch = patch;
                patch["providers"] = json!([]);
                crate::storage::save_settings(&root, patch).unwrap();
                Ok::<_, std::io::Error>(r#"{"jsonrpc":"2.0","id":8,"method":"tools/list"}"#)
            }));
            let reply = handle_mcp_post(&state, &key, &hdrs, input).await;
            let block: Value = serde_json::from_slice(
                &axum::body::to_bytes(reply.into_body(), 65536)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(block["error"]["code"], -32602, "{block}");
            crate::storage::save_settings(dir.path(), baseline.clone()).unwrap();
        }

        let settings = json!({ "mcp": { "servers": [
            { "id": "fs", "keys": ["other"] }, { "id": "web", "keys": [] }
        ] } });
        let can = |key: &ClientKey, id: &str| {
            permitted(
                &settings,
                key,
                &McpServerEntry {
                    id: id.into(),
                    enabled: true,
                    ..Default::default()
                },
                "read",
            )
        };
        assert!(!can(&key, "fs") && can(&key, "web") && !can(&key, "new"));
        let other = ClientKey::read(&json!({ "id": "other" }));
        assert!(can(&other, "fs"));
    }
}

#[cfg(test)]
#[path = "mcp_revoke_tests.rs"]
mod revocations;
