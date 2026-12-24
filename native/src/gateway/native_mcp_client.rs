//! Native Rust upstream MCP JSON-RPC client (HTTP + stdio) that hydrates `McpHub`
//! and executes real remote `tools/call` invocations without Bun.
#![allow(dead_code)]
use super::mcp_hub::{McpHub, McpToolSpec};
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub async fn http_rpc(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    let resp = client
        .post(url)
        .timeout(Duration::from_secs(30))
        .header("accept", "application/json")
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("MCP HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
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
    let result = http_rpc(client, url, "tools/list", json!({})).await?;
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
    hub.set_server_tools(server_id, specs);
    Ok(count)
}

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
    let cmd = entry.command.unwrap_or_default();
    let doc = stdio_rpc(&cmd, &entry.args, "tools/list", json!({})).await?;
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
    mcp.set_server_tools(id, specs);
    Ok(count)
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
    let resolved_cmd = if !explicit_cmd.is_empty() {
        (explicit_cmd.to_owned(), explicit_args)
    } else if let Some(e) =
        entry_opt.filter(|e| e.command.as_deref().is_some_and(|c| !c.is_empty()))
    {
        (e.command.unwrap_or_default(), e.args)
    } else {
        (String::new(), Vec::new())
    };
    if resolved_url.is_empty() && resolved_cmd.0.is_empty() {
        return Err("missing_url");
    }
    let started = std::time::Instant::now();
    let res = if !resolved_url.is_empty() {
        http_rpc(client, &resolved_url, "tools/list", json!({})).await
    } else {
        stdio_rpc(&resolved_cmd.0, &resolved_cmd.1, "tools/list", json!({})).await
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

/// Runs a single line-delimited JSON-RPC request against a local stdio MCP server.
pub async fn stdio_rpc(
    program: &str,
    args: &[String],
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("missing stdin")?;
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut line = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    }))
    .map_err(|e| e.to_string())?;
    line.push(b'\n');
    stdin.write_all(&line).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;
    drop(stdin);

    let mut reply = String::new();
    let mut reader = BufReader::new(stdout);
    tokio::time::timeout(Duration::from_secs(15), reader.read_line(&mut reply))
        .await
        .map_err(|_| "stdio MCP timeout".to_owned())?
        .map_err(|e| e.to_string())?;
    let _ = child.kill().await;
    let doc: Value = serde_json::from_str(reply.trim()).map_err(|e| e.to_string())?;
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
                        "error": { "code": -32601, "message": "unknown" }
                    })),
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let url = format!("http://{addr}/mcp");
        let client = reqwest::Client::new();
        let hub = McpHub::default();
        hub.upsert_server(McpServerEntry {
            id: "rem".into(),
            name: "Remote".into(),
            enabled: true,
            url: Some(url.clone()),
            command: None,
            disabled_tools: Vec::new(),
            ..Default::default()
        });
        assert_eq!(
            sync_http_server_tools(&client, &hub, "rem", &url)
                .await
                .unwrap(),
            1
        );
        assert!(hub.resolve_tool("rem__echo").is_some());
        let res = call_http_tool(&client, &url, "echo", json!({ "text": "hello-mcp" }))
            .await
            .unwrap();
        assert_eq!(res["content"][0]["text"], "hello-mcp");
    }
}
