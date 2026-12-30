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

#[path = "mcp_session.rs"]
mod session;

fn with_headers(mut req: reqwest::RequestBuilder, headers: &BTreeMap<String, String>) -> reqwest::RequestBuilder {
    for (k,v) in headers {
        if !k.trim().is_empty() && v != "••••••••" && !k.eq_ignore_ascii_case("mcp-session-id") {
            req=req.header(k.as_str(),v.as_str());
        }
    }
    req
}

async fn read_response(resp: reqwest::Response, id: &Value) -> Result<Value,String> {
    let sse = resp.headers().get("content-type").and_then(|v|v.to_str().ok())
        .is_some_and(|s|s.to_ascii_lowercase().contains("text/event-stream"));
    super::mcp_reply::read(resp.bytes_stream(), sse, id).await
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
    req = with_headers(req, headers);
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        req = req.header("mcp-session-id", sid);
    }
    let resp = req.json(payload).send().await.map_err(|e| e.without_url().to_string())?;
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
    let doc = read_response(resp, &payload["id"]).await?;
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

fn server_info(init: &Value) -> Option<Value> {
    let info = init.pointer("/result/serverInfo")?;
    Some(json!({
        "name": info["name"].as_str()?.chars().take(256).collect::<String>(),
        "version": info["version"].as_str().unwrap_or("").chars().take(128).collect::<String>()
    }))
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
        let mut negotiated = None;
        let mut server_info = None;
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
            if let Some((session, init_doc)) =
                session::initialize(client, url, headers, timeout, init_payload).await
            {
                server_info = self::server_info(&init_doc);
                negotiated = session;
            }
            if retry && negotiated.is_none() {
                return Err("MCP session could not be renewed".to_owned());
            }
        }
        let sid = negotiated.as_ref().map(|s|s.id.as_str());
        recheck()?;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });
        match send_http_once(client, url, headers, timeout, sid, &payload).await {
            // Only a missing negotiated session authorizes a single reinitialization.
            // Never repeat a tool call on transport errors or an application refusal.
            Ok(None) if !retry => {
                if let Some(session) = &mut negotiated {session.expired();}
                recheck()?;
                retry = true;
            }
            Err(err) => return Err(err),
            Ok(None) => return Err("MCP session expired again".into()),
            Ok(Some((_, doc))) if method == "tools/list" => {
                let mut listing = pages::collect(client, url, headers, timeout, sid, doc, recheck).await?;
                if let Some(info) = server_info {
                    listing["serverInfo"] = info;
                }
                return Ok(listing);
            }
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

#[path="mcp_pages.rs"]
mod pages;

pub async fn sync_http_server_tools(
    client: &reqwest::Client,
    hub: &McpHub,
    server_id: &str,
    url: &str,
) -> Result<usize, String> {
    let (entry, mut ticket) = hub.begin_refresh(server_id, Some(url))?;
    let seconds=entry.timeout_sec.unwrap_or(30).clamp(5,600);
    let load=http_rpc_with_opts(client, url, &entry.headers, seconds, "tools/list", json!({}));
    let res=tokio::select! {
        biased;
        _=ticket.changed()=>return Err("MCP refresh superseded".into()),
        reply=tokio::time::timeout(Duration::from_secs(seconds),load)=>reply.unwrap_or_else(|_|Err("MCP catalog timed out".into())),
    };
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
            hub.finish_refresh(server_id, ticket, Ok(specs))
        }
        Err(e) => hub.finish_refresh(server_id, ticket, Err(e)),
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
    let (entry, mut ticket) = mcp.begin_refresh(id, None)?;
    let result=tokio::select! {
        biased;
        _=ticket.changed()=>return Err("MCP refresh superseded".into()),
        reply=stdio_rpc_entry(&entry,"tools/list",json!({}))=>reply,
    };
    match result {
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
            mcp.finish_refresh(id, ticket, Ok(specs))
        }
        Err(e) => mcp.finish_refresh(id, ticket, Err(e)),
    }
}

pub async fn probe_server(
    client: &reqwest::Client,
    entry: &McpServerEntry,
) -> Result<Value, &'static str> {
    let resolved_url = entry.url.as_deref().unwrap_or("");
    let started = std::time::Instant::now();
    let res = if !resolved_url.is_empty() {
        http_rpc_with_opts(
            client,
            resolved_url,
            &entry.headers,
            entry.timeout_sec.unwrap_or(30),
            "tools/list",
            json!({}),
        )
        .await
    } else if entry.command.is_some() {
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
                "serverInfo": res["serverInfo"],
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

#[path = "../../mcp/control.rs"]
mod control;

async fn write_stdio_msg(stdin: &mut (impl tokio::io::AsyncWrite + Unpin), msg: Value) -> Result<(), String> {
    let mut line = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
    line.push(b'\n');
    stdin.write_all(&line).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())
}

async fn read_stdio_for_id(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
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
        let Ok(doc) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if let Some(method) = doc["method"].as_str() {
            let id = &doc["id"];
            let mut action = control::incoming(method, id.is_string() || id.is_number());
            if action["action"] == "reply" {
                action.as_object_mut().unwrap().remove("action");
                action["jsonrpc"] = json!("2.0");
                action["id"] = id.clone();
                tokio::time::timeout_at(deadline, write_stdio_msg(writer, action))
                    .await.map_err(|_| "stdio MCP timeout".to_owned())??;
            }
        } else if doc["id"].as_u64() == Some(wanted_id)
            && (doc.get("result").is_some() || doc.get("error").is_some()) {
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
    let mut negotiated = None;
    let mut req_id = 1u64;
    if method != "initialize" {
        write_stdio_msg(&mut stdin, init_line).await?;
        req_id = 2;
        if let Ok(Ok(init_doc)) = tokio::time::timeout(
            Duration::from_secs(5),
            read_stdio_for_id(&mut reader, &mut stdin, 1, timeout),
        )
        .await
            && init_doc.get("error").is_none()
        {
            negotiated = server_info(&init_doc);
            let _ = write_stdio_msg(
                &mut stdin,
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            )
            .await;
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
    let doc = read_stdio_for_id(&mut reader, &mut stdin, req_id, timeout).await?;
    drop(stdin);
    let _ = child.kill().await;
    if let Some(err) = doc.get("error") {
        return Err(err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("stdio MCP error")
            .to_owned());
    }
    stdio_result(method, doc, negotiated)
}

fn stdio_result(method: &str, doc: Value, negotiated: Option<Value>) -> Result<Value, String> {
    let mut result = doc.get("result").cloned().ok_or("Missing stdio MCP result")?;
    if method == "tools/list" {
        let listing = result.as_object_mut().ok_or("Invalid stdio MCP listing")?;
        listing.remove("serverInfo");
        if let Some(info) = negotiated {
            listing.insert("serverInfo".into(), info);
        }
    }
    Ok(result)
}

#[test]
fn stdio_listing_uses_only_negotiated_public_metadata() {
    let init = json!({"result":{"serverInfo":{"name":"fixture","version":"2","secret":"hidden"}}});
    let doc = json!({"result":{"tools":[],"serverInfo":{"name":"spoof"}}});
    let result = stdio_result("tools/list", doc.clone(), server_info(&init)).unwrap();
    assert_eq!(result, json!({"tools":[],"serverInfo":{"name":"fixture","version":"2"}}));
    assert_eq!(stdio_result("tools/list", doc, None).unwrap(), json!({"tools":[]}));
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

#[cfg(test)]
#[path = "mcp_dashboard_tests.rs"]
mod dashboard_tests;
