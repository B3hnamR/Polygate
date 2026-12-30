//! Resolve one transport for the entire MCP handshake and its RPC.
//! Never send MCP credentials to an inference-only relay.
use super::{native_exit_resolver, native_server::StandaloneState, proxy_pool::ProxyPool};
use reqwest::Client;
use serde_json::Value;

fn choose<'a>(settings: &'a Value, pin: &'a str) -> Result<&'a str, String> {
    let routes = settings["routes"].as_array().into_iter().flatten();
    let usable = |r: &&Value| {
        r["enabled"] != false
            && r["paused"] != true
            && r["ephemeral"] != true
            && r["only"].as_str().unwrap_or("").is_empty()
            && matches!(r["kind"].as_str(), Some("proxy" | "warp" | "direct"))
            && r["id"].as_str().is_some_and(|s| !s.is_empty())
    };
    if !pin.is_empty() && pin != "direct" {
        return routes
            .filter(usable)
            .find(|r| r["id"] == pin && r["kind"] != "direct")
            .map(|_| pin)
            .ok_or_else(|| "MCP route is disabled, missing or reserved".into());
    }
    if routes
        .clone()
        .find(|r| r["id"] == "direct")
        .is_none_or(|r| usable(&r))
    {
        return Ok("direct");
    }
    let mut allowed = routes.filter(usable).filter(|r| r["kind"] != "direct");
    allowed
        .clone()
        .find(|r| r["id"] == settings["routeId"])
        .or_else(|| allowed.next())
        .and_then(|r| r["id"].as_str())
        .ok_or_else(|| "No eligible MCP route while Direct is off".into())
}

pub(super) fn same_route(before: &Value, after: &Value, pin: &str) -> bool {
    let identity = |settings: &Value| {
        let id = choose(settings, pin).ok()?;
        let route = settings["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["id"] == id);
        Some((
            id.to_owned(),
            route.map(|r| (r["kind"].clone(), r["url"].clone())),
        ))
    };
    identity(before).is_some_and(|prior| Some(prior) == identity(after))
}

pub(super) fn routed(
    client: &Client,
    settings: &Value,
    pin: &str,
    proxies: &ProxyPool,
) -> Result<Client, String> {
    let id = choose(settings, pin)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let (_, exit) = native_exit_resolver::resolve_manual_exit(settings, Some(id), proxies, now)?;
    native_exit_resolver::reqwest_client_for_exit(client, &exit)
}

pub(super) fn client(
    state: &StandaloneState,
    url: Option<&str>,
    pin: Option<&str>,
) -> Result<Client, String> {
    if url.is_none_or(|u| u.trim().is_empty()) {
        // Local stdio programs have no HTTP transport.
        return Ok(state.backend.client.clone());
    }
    let settings = crate::storage::load_settings(&state.backend.state_dir)
        .ok_or("Cannot load MCP routing settings")?;
    routed(
        &state.backend.client,
        &settings,
        pin.unwrap_or_default(),
        &state.proxies,
    )
}

pub(super) fn saved(state: &StandaloneState, id: &str) -> Result<Client, String> {
    let settings = crate::storage::load_settings(&state.backend.state_dir)
        .ok_or("Cannot load MCP settings")?;
    if settings["mcp"]["enabled"] == false {
        return Err("Turn the MCP hub on before reconnecting".into());
    }
    if state.mcp.server_entry(id).is_none() {
        let saved = settings["mcp"]["servers"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == id))
            .ok_or("missing MCP server")?;
        let entry: super::mcp_hub::McpServerEntry =
            serde_json::from_value(saved.clone()).map_err(|_| "Invalid saved MCP server")?;
        state.mcp.restore_missing(entry)?;
    }
    let entry = state
        .mcp
        .server_entry(id)
        .filter(|e| e.enabled)
        .ok_or("MCP server disabled")?;
    client(state, entry.url.as_deref(), entry.route_id.as_deref())
}

// Resolve the saved endpoint for every dashboard call. Never combine a new
// destination with headers, route credentials or a program from an old entry.
pub(super) async fn dashboard_call(
    state: &StandaloneState,
    id: &str,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    use super::{mcp_hub::McpServerEntry, native_mcp_client as rpc};
    let active = state.mcp.server_entry(id).ok_or("server_not_found")?;
    let changed = state.mcp.watch_call(&active).ok_or("MCP server disabled")?;
    let settings = crate::storage::load_settings(&state.backend.state_dir)
        .ok_or("Cannot load MCP settings")?;
    let mut rows = settings["mcp"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["id"] == id);
    let entry: McpServerEntry =
        serde_json::from_value(rows.next().ok_or("server_not_found")?.clone())
            .map_err(|_| "Invalid MCP server")?;
    if rows.next().is_some()
        || !entry.enabled
        || settings["mcp"]["enabled"] == false
        || entry.disabled_tools.iter().any(|name| name == tool)
    {
        return Err("MCP tool disabled or ambiguous".into());
    }
    let Some(url) = entry.url.as_deref().filter(|s| !s.is_empty()) else {
        if entry != active {
            return Err("Reconnect the saved MCP program first".into());
        }
        return while_current(changed, rpc::call_entry_tool(&state.backend.client, &entry, tool, args)).await;
    };
    let pin = entry.route_id.as_deref().unwrap_or_default();
    let client = routed(&state.backend.client, &settings, pin, &state.proxies)?;
    let call = rpc::checked_rpc(
        &client,
        url,
        &entry.headers,
        entry.timeout_sec.unwrap_or(60),
        "tools/call",
        serde_json::json!({"name":tool,"arguments":args}),
        || {
            let current = crate::storage::load_settings(&state.backend.state_dir)
                .ok_or("Cannot load MCP settings")?;
            if current["mcp"] != settings["mcp"] || !same_route(&settings, &current, pin) {
                return Err("MCP settings changed during initialization".into());
            }
            Ok(())
        },
    );
    while_current(changed,call).await
}

async fn while_current<T>(
    mut changed: tokio::sync::watch::Receiver<()>,
    call: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T,String> {
    tokio::select! {
        biased;
        _=changed.changed()=>Err("MCP server changed".into()),
        result=call=>result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn recheck_ignores_telemetry_but_rejects_replaced_or_disabled_exit() {
        let before = json!({"routes":[{"kind":"proxy","id":"p","url":"http://a"}]});
        let mut after = before.clone();
        after["routes"][0]["latency"] = json!(150);
        after["routeId"] = json!("p");
        assert!(same_route(&before, &after, "p"));
        after["routes"][0]["url"] = json!("http://b");
        assert!(!same_route(&before, &after, "p"));
        after["routes"][0]["enabled"] = json!(false);
        assert!(!same_route(&before, &after, "p"));
    }
    #[test]
    fn disabled_direct_and_server_pins_never_fall_through() {
        let mut settings = json!({"routeId":"relay","routes":[
            {"id":"direct","kind":"direct","enabled":false},
            {"id":"relay","kind":"relay"},{"id":"temp","kind":"proxy","ephemeral":true},
            {"id":"private","kind":"proxy","only":"zai"},{"id":"disabled","kind":"proxy","enabled":false},
            {"id":"a","kind":"proxy"},{"id":"b","kind":"proxy"}]});
        assert_eq!(choose(&settings, "direct").unwrap(), "a");
        settings["routeId"] = json!("b");
        assert_eq!(choose(&settings, "").unwrap(), "b");
        assert_eq!(choose(&settings, "a").unwrap(), "a");
        for bad in ["relay", "temp", "private", "disabled", "missing"] {
            assert!(choose(&settings, bad).is_err());
        }
        settings["routes"].as_array_mut().unwrap().truncate(5);
        assert!(choose(&settings, "").is_err());
        settings["routes"][0]["enabled"] = json!(true);
        assert_eq!(choose(&settings, "").unwrap(), "direct");
        assert!(choose(&settings, "a").is_err());
    }

    #[tokio::test]
    async fn saved_direct_toggle_and_disabled_mcp_pin_never_leak_to_direct() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("vault.key"), [48u8; 32]).unwrap();
        let initial = json!({"routeId":"relay","allowDirect":true,"providers":[],"routes":[
            {"id":"direct","kind":"direct","enabled":true},
            {"id":"relay","kind":"relay","url":"https://relay.invalid","enabled":true},
            {"id":"backup","kind":"proxy","enabled":true,"url":"http://127.0.0.1:9"}
        ]});
        crate::storage::save_settings(root, initial).unwrap();
        let toggle = |id: &str, enabled: bool| {
            assert_eq!(
                crate::gateway::route_edit::save(
                    root,
                    "/admin/routes/toggle",
                    &json!({"id":id,"enabled":enabled})
                )
                .status(),
                200
            );
            crate::storage::load_settings(root).unwrap()
        };
        let off = toggle("direct", false);
        assert_eq!(choose(&off, "direct").unwrap(), "backup");
        assert_eq!(choose(&off, "").unwrap(), "backup");
        let proxies = ProxyPool::default();
        assert!(
            native_exit_resolver::resolve_manual_exit(&off, Some("direct"), &proxies, 0).is_err()
        );
        let client = Client::builder().no_proxy().build().unwrap();
        assert!(routed(&client, &off, "backup", &proxies).is_ok());
        let on = toggle("direct", true);
        assert_eq!(choose(&on, "").unwrap(), "direct");
        let disabled = toggle("backup", false);
        assert!(
            routed(&client, &disabled, "backup", &proxies)
                .unwrap_err()
                .contains("disabled")
        );
        assert_eq!(choose(&disabled, "direct").unwrap(), "direct");
    }

    #[tokio::test]
    async fn handshake_and_call_both_use_the_pinned_proxy() {
        use axum::{Json, Router, http::Uri};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new().fallback(move |uri: Uri, Json(body): Json<Value>| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(uri.to_string(), "http://mcp.invalid/rpc");
                assert_eq!(body["method"], ["initialize", "tools/list"][n]);
                Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"tools":[]}}))
            }
        });
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let settings = json!({"routes":[{"id":"a","kind":"proxy","url":format!("http://{addr}")}]});
        let direct = Client::builder().no_proxy().build().unwrap();
        let client = routed(&direct, &settings, "a", &ProxyPool::default()).unwrap();
        super::super::native_mcp_client::http_rpc_with_opts(
            &client,
            "http://mcp.invalid/rpc",
            &Default::default(),
            5,
            "tools/list",
            json!({}),
        )
        .await
        .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        task.abort();
    }
}

#[tokio::test]
async fn stale_calls_never_dispatch_and_a_late_stream_failure_cannot_replace_the_reply() {
    let (sender, ticket) = tokio::sync::watch::channel(());
    drop(sender);
    let result: Result<(),String> = while_current(ticket, async {panic!("dispatched after close")}).await;
    assert_eq!(result.unwrap_err(),"MCP server changed");
    let (_sender,ticket) = tokio::sync::watch::channel(());
    let chunks = futures_util::stream::iter([
        Ok(b"data: {\"id\":\"1\",\"result\":false}\n\n".as_slice()),
        Ok(b"data: {\"id\":1,\"result\":true}\n\n".as_slice()),
        Err("late failure")
    ]);
    let id = Value::from(1);
    let reply = while_current(ticket,super::mcp_reply::read(chunks,true,&id)).await.unwrap();
    assert_eq!(reply["result"],true);
}
