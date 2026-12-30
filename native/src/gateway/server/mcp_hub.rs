//! Native Rust MCP hub coordinator layered over `native/src/mcp/` policy modules.
//! Manages server entries, discovered tool schemas, disabled tool filtering,
//! session IDs with TTL, and bounded call logs without Bun.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[path = "../../mcp/names.rs"]
mod names;

// Assign public names across the whole catalog before caller-specific filtering.
fn index_tools(g: &mut HubInner) {
    let rows: Vec<_> = g.tools.values().flatten()
        .map(|t| [t.server_id.clone(), t.server_id.clone(), t.name.clone()]).collect();
    for (spec, name) in g.tools.values_mut().flatten().zip(names::assign(&rows)) {
        spec.exposed_name = name;
    }
}

const MAX_CALL_LOGS: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub route_id: Option<String>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolSpec {
    pub server_id: String,
    pub name: String,
    pub exposed_name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCallLog {
    pub ts_ms: u64,
    pub server_id: String,
    pub tool: String,
    pub ok: bool,
    pub duration_ms: u64,
}

// Weak handles pin identity without retaining credentials from removed servers.
pub(super) struct ServerIdentities(BTreeMap<String, std::sync::Weak<McpServerEntry>>);

struct HubInner {
    servers: BTreeMap<String, Arc<McpServerEntry>>,
    calls: BTreeMap<String, tokio::sync::watch::Sender<()>>,
    refreshes: BTreeMap<String, tokio::sync::watch::Sender<()>>,
    tools: BTreeMap<String, Vec<McpToolSpec>>,
    errors: BTreeMap<String, String>,
    sessions: HashMap<String, u64>,
    logs: VecDeque<McpCallLog>,
}

#[derive(Clone)]
pub struct McpHub {
    inner: Arc<Mutex<HubInner>>,
    session_ttl_ms: u64,
}

impl Default for McpHub {
    fn default() -> Self {
        Self::new(3_600_000)
    }
}

impl McpHub {
    pub fn new(session_ttl_ms: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HubInner {
                servers: BTreeMap::new(),
                calls: BTreeMap::new(),
                refreshes: BTreeMap::new(),
                tools: BTreeMap::new(),
                errors: BTreeMap::new(),
                sessions: HashMap::new(),
                logs: VecDeque::new(),
            })),
            session_ttl_ms,
        }
    }

    pub(super) fn begin_refresh(&self, id: &str, url: Option<&str>) -> Result<(Arc<McpServerEntry>, tokio::sync::watch::Receiver<()>), String> {
        let mut g = self.inner.lock().map_err(|_| "MCP hub unavailable")?;
        let server = g.servers.get(id).filter(|s| s.enabled && s.url.as_deref().filter(|v| !v.is_empty()) == url)
            .cloned().ok_or("MCP server changed or disabled")?;
        let (owner,ticket) = tokio::sync::watch::channel(());
        g.refreshes.insert(id.to_owned(), owner);
        Ok((server, ticket))
    }

    pub(super) fn finish_refresh(&self, id: &str, ticket: tokio::sync::watch::Receiver<()>, result: Result<Vec<McpToolSpec>,String>) -> Result<usize,String> {
        let mut g = self.inner.lock().map_err(|_| "MCP hub unavailable")?;
        if !g.refreshes.get(id).is_some_and(|current| current.subscribe().same_channel(&ticket)) {
            return Err("MCP refresh superseded".into());
        }
        g.refreshes.remove(id);
        match result {
            Ok(specs) => {
                let count = specs.len();
                g.errors.remove(id);
                g.tools.insert(id.to_owned(), specs);
                index_tools(&mut g);
                Ok(count)
            }
            Err(message) => {
                g.errors.insert(id.to_owned(), message.clone());
                Err(message)
            }
        }
    }

    // A reconnect may race a dashboard edit. Never replace a live revision
    // with an earlier copy loaded from storage.
    pub(super) fn restore_missing(&self, entry:McpServerEntry)->Result<(),String>{
        let mut g=self.inner.lock().map_err(|_|"MCP hub unavailable")?;
        if !entry.enabled || g.servers.contains_key(&entry.id){
            return Err("MCP server changed or disabled".into());
        }
        g.servers.insert(entry.id.clone(),Arc::new(entry));
        Ok(())
    }

    // Refreshing tools does not invalidate an admitted call. Changing the server does.
    pub(super) fn watch_call(&self, entry: &McpServerEntry) -> Option<tokio::sync::watch::Receiver<()>> {
        let mut g = self.inner.lock().ok()?;
        if !entry.enabled || g.servers.get(&entry.id)?.as_ref() != entry {
            return None;
        }
        Some(g.calls.entry(entry.id.clone()).or_insert_with(|| tokio::sync::watch::channel(()).0).subscribe())
    }

    pub fn upsert_server(&self, entry: McpServerEntry) {
        if let Ok(mut g) = self.inner.lock() {
            if g.servers.get(&entry.id).is_some_and(|old| old.as_ref() != &entry) {
                g.calls.remove(&entry.id);
            }
            g.refreshes.remove(&entry.id);
            g.errors.remove(&entry.id);
            if let Some(old) = g.servers.get(&entry.id)
                && (old.url != entry.url || old.command != entry.command || old.args != entry.args
                    || old.transport != entry.transport || old.headers != entry.headers || old.env != entry.env
                    || old.cwd != entry.cwd || old.route_id != entry.route_id) {
                g.tools.remove(&entry.id);
            }
            g.servers.insert(entry.id.clone(), Arc::new(entry));
        }
    }

    // An empty key list grants unrestricted access. Only disable servers that
    // lost their last explicit grant, and invalidate their in-flight refreshes.
    pub(super) fn revoke_key(&self, key: &str) {
        let mut hub = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let HubInner { servers, refreshes, calls, .. } = &mut *hub;
        for (id, current) in servers {
            if !current.keys.iter().any(|k| k == key) {
                continue;
            }
            calls.remove(id);
            refreshes.remove(id);
            let entry = Arc::make_mut(current);
            entry.keys.retain(|k| k != key);
            if entry.keys.is_empty() {
                entry.enabled = false;
            }
        }
    }

    pub fn replace_servers(&self, entries: Vec<McpServerEntry>) {
        if let Ok(mut g) = self.inner.lock() {
            g.calls.clear();
            g.refreshes.clear();
            g.errors.clear();
            g.servers.clear();
            g.tools.clear();
            for entry in entries {
                g.servers.insert(entry.id.clone(), Arc::new(entry));
            }
        }
    }

    pub fn remove_server(&self, id: &str) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        g.calls.remove(id);
        g.refreshes.remove(id);
        g.errors.remove(id);
        g.tools.remove(id);
        g.servers.remove(id).is_some()
    }

    pub fn set_server_tools(&self, server_id: &str, specs: Vec<McpToolSpec>) {
        if let Ok(mut g) = self.inner.lock() {
            g.tools.insert(server_id.to_owned(), specs);
            index_tools(&mut g);
        }
    }

    pub fn visible_tools(&self) -> Vec<McpToolSpec> {
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, srv) in &g.servers {
            if !srv.enabled {
                continue;
            }
            if let Some(specs) = g.tools.get(id) {
                for spec in specs {
                    if !srv.disabled_tools.contains(&spec.name) {
                        out.push(spec.clone());
                    }
                }
            }
        }
        out
    }

    pub(super) fn server_ids(&self) -> std::collections::HashSet<String> {
        self.inner.lock().map(|g| g.servers.keys().cloned().collect()).unwrap_or_default()
    }

    pub fn server_url(&self, server_id: &str) -> Option<String> {
        self.inner.lock().ok()?.servers.get(server_id)?.url.clone()
    }

    pub fn server_entry(&self, server_id: &str) -> Option<McpServerEntry> {
        Some(self.inner.lock().ok()?.servers.get(server_id)?.as_ref().clone())
    }

    pub(super) fn identities(&self) -> ServerIdentities {
        let Ok(inner) = self.inner.lock() else {
            return ServerIdentities(BTreeMap::new());
        };
        ServerIdentities(inner.servers.iter()
            .map(|(id, server)| (id.clone(), Arc::downgrade(server))).collect())
    }

    pub(super) fn admitted_server(&self, identities: &ServerIdentities, id: &str) -> Option<Arc<McpServerEntry>> {
        let original = identities.0.get(id)?.upgrade()?;
        let inner = self.inner.lock().ok()?;
        Arc::ptr_eq(&original, inner.servers.get(id)?).then_some(original)
    }

    pub fn resolve_tool(&self, exposed_name: &str) -> Option<McpToolSpec> {
        self.visible_tools()
            .into_iter()
            .find(|t| t.exposed_name == exposed_name)
    }

    pub fn touch_session(&self, session_id: &str, now_ms: u64) {
        if let Ok(mut g) = self.inner.lock() {
            let ttl = self.session_ttl_ms;
            g.sessions
                .retain(|_, last| last.saturating_add(ttl) > now_ms);
            g.sessions.insert(session_id.to_owned(), now_ms);
        }
    }

    pub fn session_active(&self, session_id: &str, now_ms: u64) -> bool {
        self.inner.lock().ok().is_some_and(|g| {
            g.sessions
                .get(session_id)
                .is_some_and(|last| last.saturating_add(self.session_ttl_ms) > now_ms)
        })
    }

    pub fn record_call(&self, entry: McpCallLog) {
        if let Ok(mut g) = self.inner.lock() {
            if g.logs.len() >= MAX_CALL_LOGS {
                g.logs.pop_front();
            }
            g.logs.push_back(entry);
        }
    }

    fn build_server_view(g: &HubInner, srv: &McpServerEntry) -> Value {
        let mut obj = serde_json::to_value(srv).unwrap_or_else(|_| json!({ "id": srv.id }));
        let transport = if !srv.transport.is_empty() {
            srv.transport.as_str()
        } else if srv.url.as_deref().is_some_and(|u| !u.is_empty()) {
            "http"
        } else if srv.command.as_deref().is_some_and(|c| !c.is_empty()) {
            "stdio"
        } else {
            "http"
        };
        let specs = g.tools.get(&srv.id);
        let tools: Vec<Value> = specs
            .map(|list| {
                list.iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "exposedName": t.exposed_name,
                            "hubName": t.exposed_name,
                            "title": t.name,
                            "description": t.description,
                            "inputSchema": t.input_schema,
                            "disabled": srv.disabled_tools.contains(&t.name),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (calls, failures, ms_sum) = g
            .logs
            .iter()
            .filter(|l| l.server_id == srv.id)
            .fold((0u64, 0u64, 0u64), |(c, f, ms), l| {
                (c + 1, f + u64::from(!l.ok), ms + l.duration_ms)
            });
        let err_opt = g.errors.get(&srv.id).filter(|s| !s.is_empty()).cloned();
        let state_str = if !srv.enabled {
            "off"
        } else if err_opt.is_some() {
            "error"
        } else if !tools.is_empty() {
            "ready"
        } else {
            "idle"
        };
        if let Some(map) = obj.as_object_mut() {
            map.insert("transport".into(), json!(transport));
            let mut st = json!({
                "state": state_str,
                "calls": calls,
                "failures": failures,
                "avgMs": ms_sum / calls.max(1),
                "tools": tools,
            });
            if let Some(e) = err_opt {
                st["error"] = json!(e);
            }
            map.insert("status".into(), st);
        }
        obj
    }

    pub fn server_view(&self, id: &str) -> Option<Value> {
        let g = self.inner.lock().ok()?;
        let srv = g.servers.get(id)?;
        let mut view = Self::build_server_view(&g, srv);
        super::mcp_editor::redact(&mut view);
        Some(view)
    }

    pub fn snapshot(&self) -> Value {
        let Ok(g) = self.inner.lock() else {
            return json!({ "servers": [], "toolCount": 0, "logs": [] });
        };
        let servers: Vec<Value> = g
            .servers
            .values()
            .map(|s| Self::build_server_view(&g, s))
            .collect();
        let tool_count: usize = g
            .servers
            .iter()
            .filter(|(_, s)| s.enabled)
            .filter_map(|(id, s)| {
                g.tools.get(id).map(|list| {
                    list.iter()
                        .filter(|t| !s.disabled_tools.contains(&t.name))
                        .count()
                })
            })
            .sum();
        let logs: Vec<&McpCallLog> = g.logs.iter().collect();
        json!({ "servers": servers, "toolCount": tool_count, "logs": logs })
    }

    pub fn snapshot_with_settings(&self, settings: &Value) -> Value {
        let mut snap = self.snapshot();
        if let Some(arr) = snap.get_mut("servers").and_then(Value::as_array_mut) {
            for s in arr.iter_mut() {
                super::mcp_editor::redact(s);
            }
        }
        let mcp = settings.get("mcp");
        let can_add_local = super::client_address::may_edit_programs() && std::env::var("POLYGATE_ALLOW_LOCAL_MCP")
            .ok()
            .is_none_or(|v| v != "0");
        if let Some(obj) = snap.as_object_mut() {
            obj.insert(
                "enabled".into(),
                json!(mcp.and_then(|m| m.get("enabled")).and_then(Value::as_bool).unwrap_or(false)),
            );
            obj.insert(
                "builtin".into(),
                json!(mcp.and_then(|m| m.get("builtin")).and_then(Value::as_bool).unwrap_or(false)),
            );
            obj.insert(
                "builtinKeys".into(),
                mcp.and_then(|m| m.get("builtinKeys"))
                    .cloned()
                    .unwrap_or_else(|| json!([])),
            );
            obj.insert(
                "builtinTools".into(),
                Value::Array(super::native_mcp_builtin::builtin_tool_views()),
            );
            obj.insert("canAddLocal".into(), json!(can_add_local));
            obj.insert(
                "mode".into(),
                json!(if can_add_local { "desktop" } else { "server" }),
            );
        }
        snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_disabled_tools_tracks_sessions_and_bounds_call_logs() {
        let hub = McpHub::new(10_000);
        hub.upsert_server(McpServerEntry {
            id: "fs".into(),
            name: "Files".into(),
            enabled: true,
            url: None,
            command: Some("mcp-fs".into()),
            disabled_tools: vec!["delete".into()],
            ..Default::default()
        });
        hub.set_server_tools(
            "fs",
            vec![
                McpToolSpec {
                    server_id: "fs".into(),
                    name: "read".into(),
                    exposed_name: "fs__read".into(),
                    description: "Read file".into(),
                    input_schema: json!({"type":"object"}),
                },
                McpToolSpec {
                    server_id: "fs".into(),
                    name: "delete".into(),
                    exposed_name: "fs__delete".into(),
                    description: "Delete file".into(),
                    input_schema: json!({"type":"object"}),
                },
            ],
        );
        assert_eq!(hub.visible_tools().len(), 1);
        assert!(hub.resolve_tool("fs__read").is_some());
        assert!(hub.resolve_tool("fs__delete").is_none());

        hub.touch_session("s1", 1000);
        assert!(hub.session_active("s1", 5000));
        assert!(!hub.session_active("s1", 12_000));

        for i in 0..(MAX_CALL_LOGS + 10) {
            hub.record_call(McpCallLog {
                ts_ms: i as u64,
                server_id: "fs".into(),
                tool: "read".into(),
                ok: true,
                duration_ms: 1,
            });
        }
        assert_eq!(
            hub.snapshot()["logs"].as_array().unwrap().len(),
            MAX_CALL_LOGS
        );
        assert_eq!(hub.snapshot()["toolCount"], 1);
    }
}
