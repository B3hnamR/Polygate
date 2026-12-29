//! Native Rust implementation of the 7 built-in `polygate__*` MCP tools
//! ported from `backend/mcp/builtins.ts`: `gateway_status`, `list_models`,
//! `list_routes`, `test_route`, `recent_errors`, `read_logs`, `list_mcp_servers`.
use super::mcp_hub::McpToolSpec;
use super::native_server::StandaloneState;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn obj_schema(props: Value, required: Option<&[&str]>) -> Value {
    let mut s = json!({ "type": "object", "properties": props });
    if let Some(req) = required {
        s["required"] = json!(req);
    }
    s
}

/// Returns the 7 built-in tool specifications (with `polygate__` exposed name).
pub fn builtin_tool_specs() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            server_id: "polygate".into(),
            name: "gateway_status".into(),
            exposed_name: "polygate__gateway_status".into(),
            description: "Polygate at a glance: version, whether it can serve a request right now, the queue, and how many models, routes and MCP servers are usable.".into(),
            input_schema: obj_schema(json!({}), None),
        },
        McpToolSpec {
            server_id: "polygate".into(),
            name: "list_models".into(),
            exposed_name: "polygate__list_models".into(),
            description: "The models Polygate knows, best first, with their health. Filter by state or provider.".into(),
            input_schema: obj_schema(
                json!({
                    "state": { "type": "string", "enum": ["available", "cooldown", "unchecked", "unavailable"], "description": "Only models in this state" },
                    "provider": { "type": "string", "description": "Only this provider, for example opencode or kilo" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "At most this many (default 100)" }
                }),
                None,
            ),
        },
        McpToolSpec {
            server_id: "polygate".into(),
            name: "list_routes".into(),
            exposed_name: "polygate__list_routes".into(),
            description: "The network routes requests can take (direct, proxies, proxy pool, WARP, relays) and their health.".into(),
            input_schema: obj_schema(json!({}), None),
        },
        McpToolSpec {
            server_id: "polygate".into(),
            name: "test_route".into(),
            exposed_name: "polygate__test_route".into(),
            description: "Sends a real test request through one network route and reports whether it reached the provider and how fast.".into(),
            input_schema: obj_schema(
                json!({
                    "route": { "type": "string", "description": "Route id or name, as list_routes shows" },
                    "provider": { "type": "string", "description": "Provider to test against (default: the first that route serves)" }
                }),
                Some(&["route"]),
            ),
        },
        McpToolSpec {
            server_id: "polygate".into(),
            name: "recent_errors".into(),
            exposed_name: "polygate__recent_errors".into(),
            description: "Warnings and errors from the Polygate log, newest first.".into(),
            input_schema: obj_schema(
                json!({
                    "minutes": { "type": "integer", "minimum": 1, "maximum": 10080, "description": "How far back (default 60)" },
                    "source": { "type": "string", "description": "Only this part, for example requests, models, routes, warp, mcp" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }),
                None,
            ),
        },
        McpToolSpec {
            server_id: "polygate".into(),
            name: "read_logs".into(),
            exposed_name: "polygate__read_logs".into(),
            description: "Searches the Polygate log (the same entries as the Logs page).".into(),
            input_schema: obj_schema(
                json!({
                    "search": { "type": "string", "description": "Text to look for" },
                    "level": { "type": "string", "enum": ["info", "warn", "error"] },
                    "source": { "type": "string" },
                    "minutes": { "type": "integer", "minimum": 1, "maximum": 10080, "description": "How far back (default 60)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }),
                None,
            ),
        },
        McpToolSpec {
            server_id: "polygate".into(),
            name: "list_mcp_servers".into(),
            exposed_name: "polygate__list_mcp_servers".into(),
            description: "The MCP servers this hub connects to, whether each is connected, and its tools.".into(),
            input_schema: obj_schema(json!({}), None),
        },
    ]
}

pub fn builtin_tool_views() -> Vec<Value> {
    builtin_tool_specs()
        .into_iter()
        .map(|t| {
            let title = match t.name.as_str() {
                "gateway_status" => "Gateway status",
                "list_models" => "List models",
                "list_routes" => "List network routes",
                "test_route" => "Test a route",
                "recent_errors" => "Recent errors",
                "read_logs" => "Read the log",
                "list_mcp_servers" => "List MCP servers",
                _ => t.name.as_str(),
            };
            json!({
                "name": t.name,
                "hubName": t.exposed_name,
                "title": title,
                "description": t.description,
                "inputSchema": t.input_schema,
                "readOnly": t.name != "test_route",
            })
        })
        .collect()
}

pub fn builtin_enabled_for_tool(settings: &Value, key_id: Option<&str>, tool_name: &str) -> bool {
    let mcp = settings.get("mcp");
    if mcp
        .and_then(|m| m.get("builtin"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return false;
    }
    if let Some(kid) = key_id
        && let Some(keys) = mcp.and_then(|m| m.get("builtinKeys")).and_then(Value::as_array)
        && !keys.is_empty()
        && !keys.iter().any(|k| k.as_str() == Some(kid))
    {
        return false;
    }
    if let Some(tools) = mcp.and_then(|m| m.get("builtinTools")).and_then(Value::as_array)
        && !tools.is_empty()
        && !tools.iter().any(|t| t.as_str() == Some(tool_name))
    {
        return false;
    }
    true
}

fn wrap_result(data: Value) -> Value {
    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
    let structured = if data.is_object() {
        data
    } else {
        json!({ "items": data })
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
    })
}

pub async fn call_builtin_tool(
    state: &StandaloneState,
    tool_name: &str,
    args: Value,
) -> Result<Value, String> {
    let now = now_ms();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let data = match tool_name {
        "gateway_status" => {
            let all_models = state.models.all();
            let usable_models = all_models
                .iter()
                .filter(|m| {
                    m.state != super::model_registry::ModelState::Unavailable
                        && m.cooldown_until <= now as f64
                })
                .count();
            let routes = settings
                .get("routes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let enabled_routes = routes
                .iter()
                .filter(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                .count();
            let paused_routes = routes
                .iter()
                .filter(|r| r.get("cooldownUntil").and_then(Value::as_u64).unwrap_or(0) > now)
                .count();
            let snap = state.mcp.snapshot();
            let servers = snap
                .get("servers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let ready_servers = servers
                .iter()
                .filter(|s| s.pointer("/status/state").and_then(Value::as_str) == Some("ready"))
                .count();
            json!({
                "version": env!("CARGO_PKG_VERSION"),
                "enabled": settings.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                "ready": settings.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                "usableModels": usable_models,
                "usableRoutes": enabled_routes.saturating_sub(paused_routes),
                "uptimeSeconds": state.backend.started.elapsed().as_secs(),
                "models": { "total": all_models.len(), "available": usable_models },
                "routes": {
                    "enabled": enabled_routes,
                    "paused": paused_routes,
                    "default": settings.get("routeId").and_then(Value::as_str).unwrap_or("direct"),
                },
                "mcpServers": { "ready": ready_servers, "total": servers.len() },
            })
        }
        "list_models" => {
            let state_f = args.get("state").and_then(Value::as_str);
            let prov_f = args.get("provider").and_then(Value::as_str);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let rows: Vec<Value> = state
                .models
                .all()
                .into_iter()
                .filter(|m| {
                    let st = format!("{:?}", m.state).to_ascii_lowercase();
                    state_f.is_none_or(|f| st == f) && prov_f.is_none_or(|p| m.provider_id == p)
                })
                .take(limit)
                .map(|m| {
                    let st = format!("{:?}", m.state).to_ascii_lowercase();
                    json!({
                        "id": m.id,
                        "provider": m.provider_id,
                        "state": st,
                        "latencyMs": m.latency,
                        "context": m.context,
                        "tools": m.tools,
                        "reasoning": m.reasoning,
                    })
                })
                .collect();
            Value::Array(rows)
        }
        "list_routes" => {
            let def = settings
                .get("routeId")
                .and_then(Value::as_str)
                .unwrap_or("direct");
            let rows: Vec<Value> = settings
                .get("routes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|r| {
                            let id = r.get("id").and_then(Value::as_str).unwrap_or("");
                            json!({
                                "id": id,
                                "name": r.get("name").cloned().unwrap_or(json!(id)),
                                "kind": r.get("kind").cloned().unwrap_or(json!("direct")),
                                "enabled": r.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                                "default": id == def,
                                "status": r.get("status").cloned().unwrap_or(Value::Null),
                                "latencyMs": r.get("latency").cloned().unwrap_or(Value::Null),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Value::Array(rows)
        }
        "test_route" => {
            let wanted = args.get("route").and_then(Value::as_str).unwrap_or("").trim();
            let route = settings
                .get("routes")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|r| {
                        r.get("id").and_then(Value::as_str) == Some(wanted)
                            || r.get("name")
                                .and_then(Value::as_str)
                                .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
                    })
                });
            let Some(route) = route else {
                return Err("No route with that id or name. Call list_routes to see them.".to_owned());
            };
            let rid = route.get("id").and_then(Value::as_str).unwrap_or(wanted);
            let mut req = json!({ "id": rid });
            if let Some(p) = args.get("provider").and_then(Value::as_str) {
                req["providerId"] = json!(p);
            }
            let (_, mut res) = super::native_route_test::handle(state, &req).await;
            if let Some(o) = res.as_object_mut() {
                o.insert(
                    "route".into(),
                    route.get("name").cloned().unwrap_or(json!(rid)),
                );
            }
            res
        }
        "recent_errors" | "read_logs" => {
            let minutes = args
                .get("minutes")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .clamp(1, 10_080);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 100) as usize;
            let source = args.get("source").and_then(Value::as_str);
            let search = args
                .get("search")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase());
            let level_filter = if tool_name == "recent_errors" {
                None
            } else {
                args.get("level").and_then(Value::as_str)
            };
            let cutoff = now.saturating_sub(minutes * 60_000);
            let rows: Vec<Value> = state
                .events
                .query(source, level_filter, 200)
                .into_iter()
                .filter(|e| {
                    e.ts_ms >= cutoff
                        && (tool_name != "recent_errors"
                            || matches!(e.level.as_str(), "warn" | "error"))
                        && search
                            .as_deref()
                            .is_none_or(|q| e.message.to_ascii_lowercase().contains(q))
                })
                .take(limit)
                .map(|e| {
                    json!({
                        "time": e.ts_ms,
                        "level": e.level,
                        "source": e.tag,
                        "message": e.message,
                    })
                })
                .collect();
            Value::Array(rows)
        }
        "list_mcp_servers" => {
            let snap = state.mcp.snapshot();
            let rows: Vec<Value> = snap
                .get("servers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|s| {
                            let tools: Vec<Value> = s
                                .pointer("/status/tools")
                                .and_then(Value::as_array)
                                .map(|ts| {
                                    ts.iter()
                                        .filter(|t| t.get("disabled").and_then(Value::as_bool) != Some(true))
                                        .filter_map(|t| t.get("name").cloned())
                                        .collect()
                                })
                                .unwrap_or_default();
                            json!({
                                "name": s.get("name").cloned().unwrap_or(json!("")),
                                "transport": s.get("transport").cloned().unwrap_or(json!("http")),
                                "enabled": s.get("enabled").cloned().unwrap_or(json!(false)),
                                "state": s.pointer("/status/state").cloned().unwrap_or(json!("off")),
                                "error": s.pointer("/status/error").cloned().unwrap_or(Value::Null),
                                "tools": tools,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Value::Array(rows)
        }
        _ => return Err(format!("Unknown built-in tool: {tool_name}")),
    };
    Ok(wrap_result(data))
}
