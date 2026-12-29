//! Native Rust upstream MCP JSON-RPC client (HTTP + SSE + stdio) that hydrates `McpHub`
//! and executes real remote `tools/call` invocations without Bun.
//! Supports `headers`, `routeId`, `timeoutSec`, `initialize` + `Mcp-Session-Id`,
//! SSE `data:` frame parsing, and stdio `env`/`cwd` + handshake.
#![allow(dead_code)]
use super::mcp_hub::{McpHub, McpServerEntry, McpToolSpec};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

fn parse_sse_or_json(content_type: &str, text: &str) -> Result<Value, String> {
    if content_type.contains("text/event-stream") || text.trim_start().starts_with("data:") {
        let mut last_json: Option<Value> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(data) = trimmed.strip_prefix("data:") {
                let d = data.trim();
                if d.is_empty() || d == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(d) {
                    if v.get("result").is_some() || v.get("error").is_some() {
                        return Ok(v);
                    }
                    last_json = Some(v);
                }
            }
        }
        if let Some(v) = last_json {
            return Ok(v);
        }
        return Err("Empty SSE MCP response".to_owned());
    }
    serde_json::from_str(text).map_err(|e| e.to_string())
}

async fn send_http_once(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout: Duration,
    session_id: Option<&str>,
    payload: &Value,
) -> Result<Option<(Option<String>, Value)>, String> {
    let mut req = client
        .post(url)
        .timeout(timeout)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json");
    for (k, v) in headers {
        if !k.trim().is_empty() && v != "••••••••" {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        req = req.header("mcp-session-id", sid);
    }
    let resp = req.json(payload).send().await.map_err(|e| e.to_string())?;
    let next_sid = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if session_id.is_some() && resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("MCP HTTP {}", resp.status().as_u16()));
    }
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if text.trim().is_empty() {
        return Ok(Some((next_sid, json!({}))));
    }
    let doc = parse_sse_or_json(&ct, &text)?;
    Ok(Some((next_sid, doc)))
}

pub async fn http_rpc(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    http_rpc_with_opts(client, url, &BTreeMap::new(), 30, method, params).await
}

pub async fn http_rpc_with_opts(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout_sec: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    checked_rpc(client, url, headers, timeout_sec, method, params, || Ok(())).await
}

/// A remote initialization may take seconds. Recheck the admitted request
/// before sending a tool call, even when initialization was unsupported.
pub(super) async fn checked_rpc(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout_sec: u64,
    method: &str,
    params: Value,
    mut recheck: impl FnMut() -> Result<(), String>,
) -> Result<Value, String> {
    let timeout = Duration::from_secs(timeout_sec.clamp(5, 600));
    let mut retry = false;
    let doc = loop {
        let mut sid: Option<String> = None;
        if method != "initialize" {
            let init_payload = json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "polygate", "version": env!("CARGO_PKG_VERSION") }
                }
            });
            if let Ok(Some((init_sid, init_doc))) =
                send_http_once(client, url, headers, timeout, None, &init_payload).await
                && init_doc.get("error").is_none()
            {
                sid = init_sid.filter(|s| !s.trim().is_empty());
            }
            if retry && sid.is_none() {
                return Err("MCP session could not be renewed".to_owned());
            }
        }
        recheck()?;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });
        match send_http_once(client, url, headers, timeout, sid.as_deref(), &payload).await {
            // Only a missing negotiated session authorizes a single reinitialization.
            // Never repeat a tool call on transport errors or an application refusal.
            Ok(None) if !retry => {
                recheck()?;
                retry = true;
            }
            Err(err) => return Err(err),
            Ok(None) => return Err("MCP session expired again".into()),
            Ok(Some((_, doc))) => break doc,
        }
    };
    if let Some(err) = doc.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP error");
        return Err(msg.to_owned());
    }
    doc.get("result")
        .cloned()
        .ok_or_else(|| "Missing MCP result".to_owned())
}

pub async fn sync_http_server_tools(
    client: &reqwest::Client,
    hub: &McpHub,
    server_id: &str,
    url: &str,
) -> Result<usize, String> {
    let entry = hub.server_entry(server_id);
    let headers = entry
        .as_ref()
        .map(|e| &e.headers)
        .cloned()
        .unwrap_or_default();
    let timeout_sec = entry.and_then(|e| e.timeout_sec).unwrap_or(30);
    let res = http_rpc_with_opts(client, url, &headers, timeout_sec, "tools/list", json!({})).await;
    match res {
        Ok(result) => {
            let list = result
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let specs: Vec<McpToolSpec> = list
                .into_iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.to_owned();
                    Some(McpToolSpec {
                        server_id: server_id.to_owned(),
                        exposed_name: format!("{server_id}__{name}"),
                        name,
                        description: item
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        input_schema: item
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| json!({"type":"object"})),
                    })
                })
                .collect();
            let count = specs.len();
            hub.clear_server_error(server_id);
            hub.set_server_tools(server_id, specs);
            Ok(count)
        }
        Err(e) => {
            hub.set_server_error(server_id, e.clone());
            Err(e)
        }
    }
}

#[cfg(test)]
pub async fn call_http_tool(
    client: &reqwest::Client,
    url: &str,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, String> {
    http_rpc(
        client,
        url,
        "tools/call",
        json!({ "name": tool_name, "arguments": arguments }),
    )
    .await
}

pub async fn call_entry_tool(
    client: &reqwest::Client,
    entry: &McpServerEntry,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    if entry.url.as_deref().is_some_and(|url| !url.is_empty()) {
        call_http_entry_tool(client, entry, name, args).await
    } else if entry.command.as_deref().is_some_and(|cmd| !cmd.is_empty()) {
        stdio_rpc_entry(
            entry,
            "tools/call",
            json!({"name": name, "arguments": args}),
        )
        .await
    } else {
        Err("MCP server has no endpoint".to_owned())
    }
}

pub async fn call_http_entry_tool(
    client: &reqwest::Client,
    entry: &McpServerEntry,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let url = entry.url.as_deref().ok_or("missing_server_url")?;
    http_rpc_with_opts(
        client,
        url,
        &entry.headers,
        entry.timeout_sec.unwrap_or(60),
        "tools/call",
        json!({ "name": tool_name, "arguments": arguments }),
    )
    .await
}

pub async fn reconnect_server(
    client: &reqwest::Client,
    mcp: &McpHub,
    id: &str,
) -> Result<usize, String> {
    if let Some(url) = mcp.server_url(id).filter(|u| !u.is_empty()) {
        return sync_http_server_tools(client, mcp, id, &url).await;
    }
    let Some(entry) = mcp
        .server_entry(id)
        .filter(|e| e.command.as_deref().is_some_and(|c| !c.is_empty()))
    else {
        return Err("missing_server_url".to_owned());
    };
    match stdio_rpc_entry(&entry, "tools/list", json!({})).await {
        Ok(doc) => {
            let specs: Vec<McpToolSpec> = doc
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| {
                            let name = t.get("name").and_then(Value::as_str)?;
                            Some(McpToolSpec {
                                server_id: id.to_owned(),
                                name: name.to_owned(),
                                exposed_name: format!("{id}__{name}"),
                                description: t
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                input_schema: t
                                    .get("inputSchema")
                                    .cloned()
                                    .unwrap_or_else(|| json!({ "type": "object" })),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let count = specs.len();
            mcp.clear_server_error(id);
            mcp.set_server_tools(id, specs);
            Ok(count)
        }
        Err(e) => {
            mcp.set_server_error(id, e.clone());
            Err(e)
        }
    }
}

pub async fn probe_server(
    client: &reqwest::Client,
    mcp: &McpHub,
    val: &Value,
) -> Result<Value, &'static str> {
    let explicit_url = val.get("url").and_then(Value::as_str).unwrap_or("").trim();
    let explicit_cmd = val
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let explicit_args: Vec<String> = val
        .get("args")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let id_opt = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let entry_opt = id_opt.and_then(|id| mcp.server_entry(id));
    let resolved_url = if !explicit_url.is_empty() {
        explicit_url.to_owned()
    } else {
        entry_opt
            .as_ref()
            .and_then(|e| e.url.clone())
            .unwrap_or_default()
    };
    let resolved_headers = entry_opt
        .as_ref()
        .map(|e| e.headers.clone())
        .unwrap_or_default();
    let timeout_sec = val
        .get("timeoutSec")
        .and_then(Value::as_u64)
        .or_else(|| entry_opt.as_ref().and_then(|e| e.timeout_sec))
        .unwrap_or(30);
    let resolved_cmd = if !explicit_cmd.is_empty() {
        let mut e = entry_opt.unwrap_or_default();
        e.command = Some(explicit_cmd.to_owned());
        e.args = explicit_args;
        Some(e)
    } else {
        entry_opt.filter(|e| e.command.as_deref().is_some_and(|c| !c.is_empty()))
    };
    if resolved_url.is_empty() && resolved_cmd.is_none() {
        return Err("missing_url");
    }
    let started = std::time::Instant::now();
    let res = if !resolved_url.is_empty() {
        http_rpc_with_opts(
            client,
            &resolved_url,
            &resolved_headers,
            timeout_sec,
            "tools/list",
            json!({}),
        )
        .await
    } else if let Some(entry) = resolved_cmd.as_ref() {
        stdio_rpc_entry(entry, "tools/list", json!({})).await
    } else {
        Err("missing_url".to_owned())
    };
    Ok(match res {
        Ok(res) => {
            let tools: Vec<Value> = res
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|t| {
                            json!({
                                "name": t.get("name").and_then(Value::as_str).unwrap_or(""),
                                "description": t.get("description").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let ms = started.elapsed().as_millis() as u64;
            json!({
                "ok": true,
                "tools": tools,
                "toolCount": tools.len(),
                "ms": ms,
                "latencyMs": ms,
            })
        }
        Err(e) => json!({ "ok": false, "error": e, "tools": [] }),
    })
}

pub async fn stdio_rpc(
    program: &str,
    args: &[String],
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let entry = McpServerEntry {
        command: Some(program.to_owned()),
        args: args.to_vec(),
        ..Default::default()
    };
    stdio_rpc_entry(&entry, method, params).await
}

async fn write_stdio_msg(stdin: &mut tokio::process::ChildStdin, msg: Value) -> Result<(), String> {
    let mut line = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stdin.write_all(&line).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())
}

async fn read_stdio_for_id(
    reader: &mut BufReader<tokio::process::ChildStdout>,
    wanted_id: u64,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut line = String::new();
    loop {
        line.clear();
        let n = tokio::time::timeout_at(deadline, reader.read_line(&mut line))
            .await
            .map_err(|_| "stdio MCP timeout".to_owned())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("stdio MCP closed unexpectedly".to_owned());
        }
        if let Ok(doc) = serde_json::from_str::<Value>(line.trim())
            && doc.get("id").and_then(Value::as_u64) == Some(wanted_id)
        {
            return Ok(doc);
        }
    }
}

fn local_command(entry: &McpServerEntry) -> Result<Command,String> {
    let program = entry.command.as_deref().ok_or("missing_command")?;
    let mut cmd = Command::new(program);
    if program.trim().is_empty() || entry.args.len() > 100 {
        return Err("Invalid MCP program or argument count".into());
    }
    let packet = json!({"command":program,"args":entry.args,"env":entry.env,"cwd":entry.cwd});
    if serde_json::to_vec(&packet).map_err(|e|e.to_string())?.len() + 1 > 1024 * 1024 {
        return Err("MCP program configuration exceeds 1 MiB".into());
    }
    cmd.env_clear();
    cmd.envs(public_environment(std::env::vars_os()));
    cmd.args(&entry.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in &entry.env {
        if !k.trim().is_empty() && v != "••••••••" {
            cmd.env(k, v);
        }
    }
    if let Some(cwd) = entry.cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        cmd.current_dir(cwd);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    Ok(cmd)
}

fn public_environment(vars: impl Iterator<Item=(std::ffi::OsString,std::ffi::OsString)>)
    -> impl Iterator<Item=(std::ffi::OsString,std::ffi::OsString)> {
    vars.filter(|(key,_)| !key.to_string_lossy().to_ascii_uppercase().starts_with("POLYGATE_"))
}

/// Runs a line-delimited JSON-RPC request against a local stdio MCP server with `env`, `cwd`,
/// `timeoutSec`, and `initialize` + `notifications/initialized` handshake (keeping stdin open).
pub async fn stdio_rpc_entry(
    entry: &McpServerEntry,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let mut cmd = local_command(entry)?;
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("missing stdin")?;
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut reader = BufReader::new(stdout);
    let timeout = Duration::from_secs(entry.timeout_sec.unwrap_or(30).clamp(5, 600));

    let init_line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "polygate", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let mut req_id = 1u64;
    if method != "initialize" {
        let _ = write_stdio_msg(&mut stdin, init_line).await;
        if let Ok(init_doc) = tokio::time::timeout(
            Duration::from_secs(5),
            read_stdio_for_id(&mut reader, 1, timeout),
        )
        .await
            && init_doc.is_ok()
        {
            let _ = write_stdio_msg(
                &mut stdin,
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            )
            .await;
            req_id = 2;
        }
    }
    write_stdio_msg(
        &mut stdin,
        json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        }),
    )
    .await?;
    let doc = read_stdio_for_id(&mut reader, req_id, timeout).await?;
    drop(stdin);
    let _ = child.kill().await;
    if let Some(err) = doc.get("error") {
        return Err(err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("stdio MCP error")
            .to_owned());
    }
    doc.get("result")
        .cloned()
        .ok_or_else(|| "Missing stdio MCP result".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::mcp_hub::McpServerEntry;
    use axum::{Router, routing::post};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn syncs_remote_tools_and_executes_real_tool_call_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/mcp",
            post(|axum::Json(req): axum::Json<Value>| async move {
                match req["method"].as_str().unwrap_or("") {
                    "initialize" => axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
                    })),
                    "tools/list" => axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": {
                            "tools": [{ "name": "echo", "description": "Echoes text" }]
                        }
                    })),
                    "tools/call" => axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": {
                            "content": [{ "type": "text", "text": req["params"]["arguments"]["text"] }]
                        }
                    })),
                    _ => axum::Json(json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "error": { "code": -32601, "message": "not found" }
                    })),
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let hub = McpHub::default();
        let url = format!("http://{addr}/mcp");
        hub.upsert_server(McpServerEntry {
            id: "demo".into(),
            name: "Demo".into(),
            enabled: true,
            url: Some(url.clone()),
            ..Default::default()
        });
        let count = sync_http_server_tools(&client, &hub, "demo", &url)
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert!(hub.resolve_tool("demo__echo").is_some());

        let called = call_http_tool(&client, &url, "echo", json!({ "text": "pong" }))
            .await
            .unwrap();
        assert_eq!(called["content"][0]["text"], "pong");
    }
}

#[tokio::test]
async fn revoked_while_initializing_never_sends_the_tool_call() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rpc", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
        observed.fetch_add(1, Ordering::SeqCst);
        async move {
            assert_eq!(body["method"], "initialize");
            axum::Json(json!({"jsonrpc":"2.0","id":0,"result":{}}))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let err = checked_rpc(
        &client,
        &url,
        &BTreeMap::new(),
        5,
        "tools/call",
        json!({}),
        || {
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            Err("revoked".into())
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "revoked");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.abort();
}

#[cfg(test)]
#[path = "mcp_local_tests.rs"]
mod local_tests;
