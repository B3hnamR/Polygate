//! Native routing helpers: model chains, needs-based selection, exit-exhaustion
//! detection, OpenCode core-tool trimming, and unambiguous tool-argument repair.
use super::model_registry::ModelRecord;
use super::route_selector::{RouteSelector, Strategy};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub const CORE_TOOLS: &[&str] = &[
    "bash",
    "shell",
    "read",
    "edit",
    "write",
    "glob",
    "grep",
    "list",
    "patch",
    "apply_patch",
    "multiedit",
    "webfetch",
    "websearch",
    "codesearch",
    "task",
    "todowrite",
    "todoread",
    "skill",
    "question",
    "lsp",
    "batch",
    "invalid",
];

#[derive(Debug, Clone, Copy, Default)]
pub struct Needs {
    pub tools: bool,
    #[allow(dead_code)]
    pub images: bool,
    pub tokens: u64,
}

pub fn needs_of(chat: &Value) -> Needs {
    let tools = chat
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let images = chat
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|msgs| {
            msgs.iter().any(|m| {
                m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| {
                        parts.iter().any(|p| {
                            matches!(
                                p.get("type").and_then(Value::as_str),
                                Some("image_url" | "input_image" | "image")
                            )
                        })
                    })
            })
        });
    let tokens = super::catalog::estimate(chat)["input_tokens"]
        .as_u64()
        .unwrap_or_default();
    Needs {
        tools,
        images,
        tokens,
    }
}

fn fits_needs(m: &ModelRecord, needs: Needs) -> bool {
    if needs.tools && !m.tools {
        return false;
    }
    if needs.tokens > 0 && m.context > 0 && needs.tokens > m.context {
        return false;
    }
    true
}

fn rank_auto(usable: &[ModelRecord], mode: &str, needs: Needs) -> Vec<ModelRecord> {
    let mut list: Vec<ModelRecord> = usable.iter().filter(|m| fits_needs(m, needs)).cloned().collect();
    if list.is_empty() {
        list = usable.to_vec();
    }
    match mode {
        "auto:fast" => list.sort_by_key(|m| (m.latency == 0, m.latency, m.priority)),
        "auto:smart" => list.sort_by_key(|m| (!m.reasoning, m.priority, m.latency == 0, m.latency)),
        _ => list.sort_by_key(|m| (m.priority, m.latency == 0, m.latency)),
    }
    list
}

/// Expands a requested model string (explicit model, enabled chain, or `"auto"`)
/// into ordered candidate models, applying needs-based filtering and strategy.
pub fn expand_candidates(
    settings: &Value,
    usable: &[ModelRecord],
    requested: Option<&str>,
    needs: Needs,
    strategy: Strategy,
    selector: &RouteSelector,
    now_ms: f64,
) -> (Vec<ModelRecord>, bool) {
    let req = requested.unwrap_or("").trim();
    if let Some(chain) = settings
        .get("chains")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|c| {
                c.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                    && c.get("name").and_then(Value::as_str) == Some(req)
            })
        })
    {
        let mut picks = Vec::new();
        let mut seen = HashSet::new();
        let steps = chain
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for step in steps.iter().filter_map(Value::as_str) {
            if matches!(step, "auto" | "auto:smart" | "auto:fast") {
                for m in rank_auto(usable, step, needs).into_iter().take(3) {
                    if seen.insert(m.id.clone()) {
                        picks.push(m);
                    }
                }
                continue;
            }
            if let Some(m) = usable
                .iter()
                .find(|m| m.id == step || m.upstream_id == step)
                && seen.insert(m.id.clone())
            {
                picks.push(m.clone());
            }
        }
        return (picks, true);
    }

    if req.is_empty() || matches!(req, "auto" | "auto:smart" | "auto:fast") {
        let filtered: Vec<ModelRecord> = {
            let mut f: Vec<ModelRecord> =
                usable.iter().filter(|m| fits_needs(m, needs)).cloned().collect();
            if f.is_empty() {
                f = usable.to_vec();
            }
            f
        };
        if matches!(req, "auto:smart" | "auto:fast") {
            return (rank_auto(&filtered, req, needs), false);
        }
        let (picks, _) = selector.select_candidates(&filtered, strategy, Some("auto"), now_ms);
        return (picks, false);
    }

    let (picks, _) = selector.select_candidates(usable, strategy, Some(req), now_ms);
    (picks, false)
}

/// Returns true when an upstream refusal indicates the network exit IP itself
/// is exhausted or blocked (so trying another exit route can succeed).
pub fn is_exhausted_refusal(status: u16, raw: &str) -> bool {
    if status != 429 && status != 403 {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    lower.contains("freeusagelimit")
        || lower.contains("free usage limit")
        || lower.contains("daily limit")
        || lower.contains("ip_blocked")
        || lower.contains("unusual activity")
}

fn tool_name(t: &Value) -> &str {
    t.pointer("/function/name")
        .or_else(|| t.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Returns a copy of `chat` keeping only core coding tools plus any tool forced
/// or allowlisted by `tool_choice` / `function_call`, or `None` if nothing was trimmed.
pub fn core_only_chat(chat: &Value) -> Option<Value> {
    let tools = chat.get("tools")?.as_array()?;
    if tools.is_empty() {
        return None;
    }
    let mut required = HashSet::new();
    if let Some(forced) = chat
        .pointer("/tool_choice/function/name")
        .or_else(|| chat.pointer("/tool_choice/name"))
        .or_else(|| chat.pointer("/function_call/name"))
        .and_then(Value::as_str)
    {
        required.insert(forced.to_owned());
    }
    if chat.pointer("/tool_choice/type").and_then(Value::as_str) == Some("allowed_tools")
        && let Some(allowed) = chat
            .pointer("/tool_choice/allowed_tools/tools")
            .or_else(|| chat.pointer("/tool_choice/tools"))
            .and_then(Value::as_array)
    {
        for t in allowed {
            let n = tool_name(t);
            if !n.is_empty() {
                required.insert(n.to_owned());
            }
        }
    }
    let kept: Vec<Value> = tools
        .iter()
        .filter(|t| {
            let n = tool_name(t);
            CORE_TOOLS.contains(&n) || required.contains(n)
        })
        .cloned()
        .collect();
    if kept.len() == tools.len() || kept.is_empty() {
        return None;
    }
    let mut next = chat.clone();
    if let Some(obj) = next.as_object_mut() {
        obj.insert("tools".into(), Value::Array(kept));
    }
    Some(next)
}

fn norm_key(k: &str) -> String {
    k.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn key_synonyms(key: &str) -> &'static [&'static str] {
    match key {
        "filepath" => &[
            "path",
            "file",
            "filename",
            "targetfile",
            "absolutepath",
            "fullpath",
        ],
        "path" => &["filepath", "file", "dir", "directory", "folder"],
        "command" => &["cmd", "shellcommand", "script"],
        "content" => &["contents", "text", "filecontent"],
        "pattern" => &["glob", "regex", "query"],
        "url" => &["uri", "link"],
        "query" => &["q", "search", "searchquery"],
        "description" => &["desc"],
        _ => &[],
    }
}

fn type_fits(spec: Option<&Value>, v: &Value) -> bool {
    let Some(ty) = spec.and_then(|s| s.get("type")).and_then(Value::as_str) else {
        return true;
    };
    match ty {
        "string" => v.is_string(),
        "number" | "integer" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

/// Repairs unambiguous misnamed required tool arguments in a collected chat completion
/// using the client's `tools` schemas (matching `toolargs_policy.rs`).
pub fn repair_completion_tool_args(data: &mut Value, tools: Option<&Value>) {
    let Some(tool_list) = tools.and_then(Value::as_array) else {
        return;
    };
    let mut schemas: HashMap<&str, (&Map<String, Value>, Vec<&str>)> = HashMap::new();
    for t in tool_list {
        let f = t.get("function").unwrap_or(t);
        let Some(name) = f.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(props) = f.pointer("/parameters/properties").and_then(Value::as_object) else {
            continue;
        };
        let required: Vec<&str> = f
            .pointer("/parameters/required")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !required.is_empty() {
            schemas.insert(name, (props, required));
        }
    }
    if schemas.is_empty() {
        return;
    }
    let Some(choices) = data.get_mut("choices").and_then(Value::as_array_mut) else {
        return;
    };
    for ch in choices {
        let Some(calls) = ch
            .pointer_mut("/message/tool_calls")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for call in calls {
            let Some(name) = call.pointer("/function/name").and_then(Value::as_str) else {
                continue;
            };
            let Some((props, required)) = schemas.get(name) else {
                continue;
            };
            let Some(raw) = call.pointer("/function/arguments").and_then(Value::as_str) else {
                continue;
            };
            if let Some(fixed) = repair_single_args(props, required, raw)
                && let Some(fn_obj) = call.get_mut("function").and_then(Value::as_object_mut)
            {
                fn_obj.insert("arguments".into(), Value::String(fixed));
            }
        }
    }
}

fn repair_single_args(
    props: &Map<String, Value>,
    required: &[&str],
    raw: &str,
) -> Option<String> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let args = parsed.as_object()?;
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|r| !args.contains_key(*r))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let extra: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|k| !props.contains_key(*k))
        .collect();
    let mut rename_map: HashMap<&str, &str> = HashMap::new();
    let mut taken: HashSet<&str> = HashSet::new();
    for want in missing {
        let w = norm_key(want);
        let alts = key_synonyms(&w);
        let exact: Vec<&str> = extra
            .iter()
            .copied()
            .filter(|k| !taken.contains(*k) && norm_key(k) == w)
            .collect();
        let found: Vec<&str> = if !exact.is_empty() {
            exact
        } else {
            extra
                .iter()
                .copied()
                .filter(|k| !taken.contains(*k) && alts.contains(&norm_key(k).as_str()))
                .collect()
        };
        if found.len() == 1 && type_fits(props.get(want), &args[found[0]]) {
            taken.insert(found[0]);
            rename_map.insert(found[0], want);
        }
    }
    if rename_map.is_empty() {
        return None;
    }
    let mut out = Map::new();
    for (k, v) in args {
        let target = rename_map.get(k.as_str()).copied().unwrap_or(k.as_str());
        out.insert(target.to_owned(), v.clone());
    }
    serde_json::to_string(&Value::Object(out)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::ModelState;
    use serde_json::json;

    fn mk(id: &str, tools: bool, reasoning: bool, latency: u64, priority: i64) -> ModelRecord {
        ModelRecord {
            id: id.into(),
            provider_id: "p1".into(),
            upstream_id: id.into(),
            name: id.into(),
            state: ModelState::Available,
            tools,
            reasoning,
            latency,
            priority,
            ..ModelRecord::default()
        }
    }

    #[test]
    fn expands_chains_filters_needs_trims_tools_and_repairs_args() {
        let sel = RouteSelector::default();
        let usable = vec![
            mk("slow-tools", true, true, 900, 10),
            mk("fast-no-tools", false, false, 100, 5),
            mk("fast-tools", true, false, 200, 20),
        ];
        let settings = json!({
            "chains": [
                { "name": "coding", "enabled": true, "models": ["auto:fast", "slow-tools"] }
            ]
        });
        let needs = Needs {
            tools: true,
            images: false,
            tokens: 0,
        };
        let (picks, is_chain) = expand_candidates(
            &settings,
            &usable,
            Some("coding"),
            needs,
            Strategy::Single,
            &sel,
            1000.0,
        );
        assert!(is_chain);
        assert_eq!(picks[0].id, "fast-tools");
        assert_eq!(picks[1].id, "slow-tools");

        let chat = json!({
            "tools": [
                { "type": "function", "function": { "name": "read" } },
                { "type": "function", "function": { "name": "custom_noisy_tool" } }
            ]
        });
        let trimmed = core_only_chat(&chat).unwrap();
        assert_eq!(trimmed["tools"].as_array().unwrap().len(), 1);
        assert_eq!(trimmed["tools"][0]["function"]["name"], "read");

        let mut comp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": { "name": "read", "arguments": "{\"path\":\"src/lib.rs\"}" }
                    }]
                }
            }]
        });
        let tools_schema = json!([{
            "type": "function",
            "function": {
                "name": "read",
                "parameters": {
                    "type": "object",
                    "properties": { "filePath": { "type": "string" } },
                    "required": ["filePath"]
                }
            }
        }]);
        repair_completion_tool_args(&mut comp, Some(&tools_schema));
        assert_eq!(
            comp["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"filePath\":\"src/lib.rs\"}"
        );
    }
}
