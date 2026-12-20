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
