//! OpenCode Free identity, gate header builder, and disk-cached catalog facts.
//! Ported from `vendor/bridge/identity.js` (pinned anchors, atomic cache I/O, catalog parsing).
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub const DEFAULT_CHAT_URL: &str = "https://opencode.ai/inference/openai/v1/chat/completions";
pub const DEFAULT_RESPONSES_URL: &str = "https://opencode.ai/inference/openai/v1/responses";
pub const DEFAULT_MODELS_URL: &str = "https://opencode.ai/inference/openai/v1/models";

const GATE_ANCHORS: &[&str] = &[
    "user-agent",
    "x-opencode-client",
    "x-opencode-project",
    "x-opencode-session",
    "x-opencode-session-id",
    "x-session-affinity",
    "x-session-id",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelFacts {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub is_chat: bool,
    #[serde(default)]
    pub free: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default = "default_true")]
    pub tools: bool,
    #[serde(default)]
    pub deprecated: bool,
    pub context_limit: Option<u64>,
    pub output_limit: Option<u64>,
    pub recommended_api: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityState {
    pub version: String,
    pub user_agent: String,
    #[serde(default)]
    pub header_names: Vec<String>,
    #[serde(default)]
    pub models: BTreeMap<String, ModelFacts>,
    pub chat_url: Option<String>,
    pub responses_url: Option<String>,
    pub models_url: Option<String>,
}

impl IdentityState {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub fn save_atomic(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        use std::io::Write as _;
        temp.write_all(&data)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn model_facts(&self, model_id: &str) -> Option<&ModelFacts> {
        self.models.get(&model_id.to_ascii_lowercase())
    }

    pub fn build_gate_headers(
        &self,
        user_agent: &str,
        client: &str,
        project: &str,
        session_id: &str,
    ) -> (BTreeMap<String, String>, Vec<String>) {
        let mut names: Vec<String> = self.header_names.clone();
        for anchor in GATE_ANCHORS {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(anchor)) {
                names.push((*anchor).to_owned());
            }
        }
        let mut headers = BTreeMap::new();
        let mut unsent = Vec::new();
        for name in names {
            let lower = name.to_ascii_lowercase();
            let value = match lower.as_str() {
                "user-agent" => Some(user_agent),
                "x-opencode-client" => Some(client),
                "x-opencode-project" => Some(project),
                "x-opencode-session"
                | "x-opencode-session-id"
                | "x-session-affinity"
                | "x-session-id" => Some(session_id),
                _ => None,
            };
            match value {
                Some(v) => {
                    let key = if lower == "user-agent" {
                        "User-Agent".to_owned()
                    } else {
                        lower
                    };
                    headers.insert(key, v.to_owned());
                }
                None => unsent.push(name),
            }
        }
        (headers, unsent)
    }
}

/// Parses `opencode.models` from an OpenCode catalog JSON document.
pub fn parse_catalog_models(doc: &Value) -> BTreeMap<String, ModelFacts> {
    let mut out = BTreeMap::new();
    let Some(models) = doc
        .get("opencode")
        .and_then(|o| o.get("models"))
        .and_then(Value::as_object)
    else {
        return out;
    };
    for (id, entry) in models {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let is_chat = obj
            .get("type")
            .and_then(Value::as_str)
            .is_none_or(|t| t.eq_ignore_ascii_case("chat"));
        let cost_input = obj
            .get("cost")
            .and_then(|c| {
                c.get("input").or_else(|| {
                    c.get("text")
                        .and_then(|t| t.get("input"))
                        .and_then(|i| i.get("price"))
                })
            })
            .and_then(Value::as_f64);
        let free = obj
            .get("free")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| cost_input == Some(0.0));
        let reasoning = obj
            .get("reasoning")
            .and_then(Value::as_bool)
            .or_else(|| {
                obj.get("capabilities")
                    .and_then(|c| c.get("reasoning"))
                    .and_then(|r| r.get("supported"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let tools = obj
            .get("capabilities")
            .and_then(|c| c.get("tools"))
            .and_then(|t| t.get("supported"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        let deprecated = obj
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("deprecated"));
        let context_limit = obj
            .get("limit")
            .and_then(|l| l.get("context"))
            .and_then(Value::as_u64);
        let output_limit = obj
            .get("limit")
            .and_then(|l| l.get("output"))
            .and_then(Value::as_u64);
        let recommended_api = obj
            .get("recommended_api")
            .and_then(Value::as_str)
            .map(str::to_owned);
        out.insert(
            id.to_ascii_lowercase(),
            ModelFacts {
                id: id.clone(),
                name,
                is_chat,
                free,
                reasoning,
                tools,
                deprecated,
                context_limit,
                output_limit,
                recommended_api,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pins_anchor_headers_and_roundtrips_atomic_cache() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("identity.json");
        let state = IdentityState {
            version: "2.6.3".into(),
            user_agent: "opencode/latest/2.6.3/cli".into(),
            header_names: vec!["x-unknown-future".into(), "x-opencode-session-id".into()],
            models: parse_catalog_models(&json!({
                "opencode": {
                    "models": {
                        "glm-5.3-flash": { "cost": { "input": 0 }, "reasoning": true, "limit": { "context": 128000, "output": 16384 } },
                        "paid-model": { "cost": { "input": 2.5 }, "status": "deprecated" }
                    }
                }
            })),
            ..Default::default()
        };
        state.save_atomic(&file).unwrap();
        let loaded = IdentityState::load(&file).unwrap();
        assert_eq!(loaded.version, "2.6.3");
        assert!(loaded.model_facts("GLM-5.3-FLASH").unwrap().free);
        assert!(loaded.model_facts("glm-5.3-flash").unwrap().reasoning);
        assert!(!loaded.model_facts("paid-model").unwrap().free);
        assert!(loaded.model_facts("paid-model").unwrap().deprecated);

        let (hdrs, unsent) = loaded.build_gate_headers(
            &loaded.user_agent,
            "cli",
            "proj-sha1",
            "ses_0123456789abcdef0123456789",
        );
        assert_eq!(hdrs["User-Agent"], "opencode/latest/2.6.3/cli");
        assert_eq!(hdrs["x-opencode-client"], "cli");
        assert_eq!(hdrs["x-opencode-project"], "proj-sha1");
        assert_eq!(hdrs["x-opencode-session"], "ses_0123456789abcdef0123456789");
        assert_eq!(
            hdrs["x-opencode-session-id"],
            "ses_0123456789abcdef0123456789"
        );
        assert_eq!(unsent, vec!["x-unknown-future"]);
    }

    #[test]
    fn parses_v2_nested_pricing_and_capabilities_schema() {
        let parsed = parse_catalog_models(&json!({
            "opencode": {
                "models": {
                    "big-pickle": {
                        "type": "chat",
                        "name": "Big Pickle",
                        "cost": { "text": { "input": { "price": 0 }, "output": { "price": 0 } } },
                        "capabilities": {
                            "tools": { "supported": true },
                            "reasoning": { "supported": true }
                        },
                        "limit": { "context": 200000, "output": 32000 }
                    },
                    "jev-1.13-free": {
                        "type": "decision",
                        "cost": { "text": { "input": { "price": 0 }, "output": { "price": 0 } } },
                        "capabilities": { "tools": { "supported": false } }
                    },
                    "paid-v2": {
                        "type": "chat",
                        "cost": { "text": { "input": { "price": 0.75 }, "output": { "price": 3.75 } } }
                    }
                }
            }
        }));
        let pickle = &parsed["big-pickle"];
        assert!(pickle.free);
        assert!(pickle.is_chat);
        assert!(pickle.reasoning);
        assert!(pickle.tools);
        assert_eq!(pickle.name, "Big Pickle");
        assert_eq!(pickle.context_limit, Some(200000));
        assert!(!parsed["jev-1.13-free"].is_chat);
        assert!(!parsed["paid-v2"].free);
    }
}
