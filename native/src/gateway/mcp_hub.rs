//! Native Rust MCP hub coordinator layered over `native/src/mcp/` policy modules.
//! Manages server entries, discovered tool schemas, disabled tool filtering,
//! session IDs with TTL, and bounded call logs without Bun.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_CALL_LOGS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerEntry {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub url: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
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

struct HubInner {
    servers: BTreeMap<String, McpServerEntry>,
    tools: BTreeMap<String, Vec<McpToolSpec>>,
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
                tools: BTreeMap::new(),
                sessions: HashMap::new(),
                logs: VecDeque::new(),
            })),
            session_ttl_ms,
        }
    }

    pub fn upsert_server(&self, entry: McpServerEntry) {
        if let Ok(mut g) = self.inner.lock() {
            g.servers.insert(entry.id.clone(), entry);
        }
    }

    pub fn remove_server(&self, id: &str) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        g.tools.remove(id);
        g.servers.remove(id).is_some()
    }

    pub fn set_server_tools(&self, server_id: &str, specs: Vec<McpToolSpec>) {
        if let Ok(mut g) = self.inner.lock() {
            g.tools.insert(server_id.to_owned(), specs);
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

    pub fn server_url(&self, server_id: &str) -> Option<String> {
        self.inner.lock().ok()?.servers.get(server_id)?.url.clone()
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

    pub fn snapshot(&self) -> Value {
        let Ok(g) = self.inner.lock() else {
            return json!({ "servers": [], "toolCount": 0, "logs": [] });
        };
        let servers: Vec<&McpServerEntry> = g.servers.values().collect();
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
