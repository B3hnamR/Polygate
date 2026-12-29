//! Accumulate pages on the negotiated session. Publish only a complete catalog.
use super::*;
use std::collections::HashSet;

pub(super) async fn collect(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout: Duration,
    session: Option<&str>,
    mut doc: Value,
    mut recheck: impl FnMut() -> Result<(), String>,
) -> Result<Value, String> {
    let mut seen = HashSet::new();
    let mut tools = Vec::new();
    let mut total = 0usize;
    for page in 1..=100 {
        recheck()?;
        if let Some(error) = doc.get("error") {
            return Err(error["message"].as_str().unwrap_or("MCP error").to_owned());
        }
        let result = &mut doc["result"];
        let rows = result
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .ok_or("Missing MCP tools list")?;
        total = total.saturating_add(
            serde_json::to_vec(rows)
                .map_err(|_| "Invalid MCP tools")?
                .len(),
        );
        if total > 16 * 1024 * 1024 || tools.len() + rows.len() > 10000 {
            return Err("MCP catalog too large".into());
        }
        tools.append(rows);
        let cursor = match result.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()).filter(|v| !v.is_empty()),
            _ => return Err("Invalid MCP catalog cursor".into()),
        };
        let Some(cursor) = cursor else {
            result["tools"] = Value::Array(tools);
            result.as_object_mut().unwrap().remove("nextCursor");
            return Ok(result.take());
        };
        if cursor.len() > 4096 || page == 100 {
            return Err("MCP pagination limit exceeded".into());
        }
        if !seen.insert(cursor.to_owned()) {
            return Err("MCP catalog cursor repeated".into());
        }
        let payload =
            json!({"jsonrpc":"2.0","id":page+1,"method":"tools/list","params":{"cursor":cursor}});
        let (_, next) = send_http_once(client, url, headers, timeout, session, &payload)
            .await?
            .ok_or("MCP catalog session expired")?;
        doc = next;
    }
    Err("MCP pagination limit exceeded".into())
}

#[cfg(test)]
#[path = "mcp_page_tests.rs"]
mod tests;
