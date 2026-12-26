//! Port of `chatToolGuard` from `vendor/bridge/server.js`. OpenCode requests carry
//! injected placeholder tools and renamed client tools, so calls are held until
//! their full name is known, checked against what the client offered, and
//! restored to the client's own name.
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const CONTRACT: &str =
    "Upstream returned a tool call not permitted by the client's offered tools or tool_choice";
const TOO_LARGE: &str = "Upstream exceeded the buffered tool-call limit";
const AFTER_END: &str = "Upstream sent choice data after its terminal event";
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_CALLS: usize = 128;

pub(super) struct ToolGuard {
    /// Wire name to the client's name.
    allowed: BTreeMap<String, String>,
    pending: BTreeMap<u64, BTreeMap<u64, Value>>,
    closed: BTreeSet<u64>,
    bytes: usize,
    calls: usize,
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn adds_nothing(delta: Option<&Map<String, Value>>) -> bool {
    delta.is_none_or(|d| d.iter().all(|(key, v)| key == "role" || is_empty(v)))
}

impl ToolGuard {
    pub fn new(allowed: BTreeMap<String, String>) -> Self {
        Self {
            allowed,
            pending: BTreeMap::new(),
            closed: BTreeSet::new(),
            bytes: 0,
            calls: 0,
        }
    }

    fn release(&mut self, index: u64) -> Result<Vec<Value>, &'static str> {
        self.pending
            .remove(&index)
            .into_iter()
            .flat_map(BTreeMap::into_values)
            .map(|mut call| {
                let wire = call["function"]["name"].as_str().unwrap_or_default();
                let name = self
                    .allowed
                    .get(wire)
                    .map(String::as_str)
                    .or_else(|| {
                        self.allowed
                            .iter()
                            .any(|(k, v)| k != wire && v == wire)
                            .then_some(wire)
                    })
                    .ok_or(CONTRACT)?;
                call["function"]["name"] = json!(name);
                Ok(call)
            })
            .collect()
    }

    fn hold(&mut self, index: u64, parts: &[Value]) -> Result<(), &'static str> {
        if !parts.is_empty() && self.allowed.is_empty() {
            return Err(CONTRACT);
        }
        for part in parts {
            let function = &part["function"];
            let valid = part.is_object()
                && (part["type"].is_null() || part["type"] == "function")
                && (function["name"].is_null() || function["name"].is_string())
                && (function["arguments"].is_null() || function["arguments"].is_string());
            if !valid {
                return Err(CONTRACT);
            }
            let id = part["id"].as_str().unwrap_or_default();
            let name = function["name"].as_str().unwrap_or_default();
            let args = function["arguments"].as_str().unwrap_or_default();
            self.bytes += id.len() + name.len() + args.len();
            let slot = part["index"].as_u64().unwrap_or(0);
            let calls = self.pending.entry(index).or_default();
            if !calls.contains_key(&slot) {
                self.calls += 1;
            }
            if self.bytes > MAX_BYTES || self.calls > MAX_CALLS {
                return Err(TOO_LARGE);
            }
            let call = calls.entry(slot).or_insert_with(
                || json!({"index":slot,"type":"function","function":{"name":"","arguments":""}}),
            );
            if !id.is_empty() {
                if call["id"].as_str().is_some_and(|known| known != id) {
                    return Err(CONTRACT);
                }
                call["id"] = json!(id);
            }
            for (key, part) in [("name", name), ("arguments", args)] {
                if !part.is_empty()
                    && let Value::String(text) = &mut call["function"][key]
                {
                    text.push_str(part);
                }
            }
            let known = call["function"]["name"].as_str().unwrap_or_default();
            if !self.allowed.keys().any(|wire| wire.starts_with(known)) {
                return Err(CONTRACT);
            }
        }
        Ok(())
    }

    /// Rewrites one chunk. `Ok(false)` means nothing is left to send yet.
    pub fn feed(&mut self, chunk: &mut Value) -> Result<bool, &'static str> {
        // Index-assignment on a non-object panics, so upstream shapes use `get_mut`.
        let choices = chunk.get_mut("choices").and_then(Value::as_array_mut);
        let Some(choices) = choices.map(std::mem::take) else {
            return Ok(true);
        };
        let mut kept = Vec::with_capacity(choices.len());
        for mut choice in choices {
            let index = choice["index"].as_u64().unwrap_or(0);
            if !is_empty(&choice["message"]["tool_calls"])
                || !choice["message"]["function_call"].is_null()
            {
                return Err(CONTRACT);
            }
            let has_message = choice["message"].is_object();
            if let Some(object) = choice.as_object_mut() {
                object.retain(|key, v| key != "message" || !v.is_null());
            }
            let mut incoming = Value::Null;
            if let Some(delta) = choice.get_mut("delta").and_then(Value::as_object_mut) {
                incoming = delta.remove("tool_calls").unwrap_or_default();
                if delta.remove("function_call").is_some_and(|v| !v.is_null()) {
                    return Err(CONTRACT);
                }
            }
            if self.closed.contains(&index) {
                // OpenCode Free repeats the finished choice beside final usage.
                if !has_message && is_empty(&incoming) && adds_nothing(choice["delta"].as_object())
                {
                    continue;
                }
                return Err(AFTER_END);
            }
            let held = !is_empty(&incoming);
            if held {
                self.hold(index, incoming.as_array().ok_or(CONTRACT)?)?;
            }
            if let Some(reason) = choice["finish_reason"].as_str().map(str::to_owned) {
                let calls = self.release(index)?;
                if !calls.is_empty() {
                    if !choice["delta"].is_object() {
                        choice["delta"] = json!({});
                    }
                    choice["delta"]["tool_calls"] = Value::Array(calls);
                } else if matches!(reason.as_str(), "tool_calls" | "function_call") {
                    return Err(CONTRACT);
                }
                self.closed.insert(index);
            } else if held && choice["delta"].as_object().is_none_or(Map::is_empty) {
                continue;
            }
            kept.push(choice);
        }
        let keep = !kept.is_empty() || !chunk["usage"].is_null();
        chunk["choices"] = Value::Array(kept);
        Ok(keep)
    }

    /// Releases calls from choices the upstream ended with only `[DONE]`.
    pub fn finish(&mut self) -> Result<Option<Value>, &'static str> {
        let open: Vec<u64> = self.pending.keys().copied().collect();
        let mut choices = Vec::new();
        for index in open {
            let calls = self.release(index)?;
            self.closed.insert(index);
            choices.push(
                json!({"index":index,"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}),
            );
        }
        Ok((!choices.is_empty())
            .then(|| json!({"object":"chat.completion.chunk","choices":choices})))
    }
}

const TOOL_RULE_MARKER: &str = "CRITICAL TOOL RULE:";
const TOOL_RETRY_MARKER: &str =
    "CORRECTION: Your previous reply tried to call an unavailable placeholder tool.";

pub(super) fn is_unpermitted_tool_error(msg: &str) -> bool {
    msg.contains(CONTRACT) || msg.contains("not permitted by the client's offered tools")
}

pub(super) fn client_tool_names(chat: &Value) -> Vec<String> {
    let Some(tools) = chat.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for t in tools {
        if let Some(kind) = t.get("type").and_then(Value::as_str)
            && kind != "function"
        {
            continue;
        }
        let name = t
            .pointer("/function/name")
            .or_else(|| t.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !name.is_empty() && seen.insert(name.to_owned()) {
            out.push(name.to_owned());
        }
    }
    out
}

fn replace_note_text(text: &mut String, marker: &str, note: &str) -> bool {
    let Some(pos) = text.find(marker) else {
        return false;
    };
    let rest = &text[pos..];
    let end = pos + rest.find("\n\n").unwrap_or(rest.len());
    *text = format!("{}{}{}", &text[..pos], note, &text[end..]);
    true
}

fn append_system_note(chat: &mut Value, marker: &str, note: &str) {
    let Some(messages) = chat.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    if let Some(sys) = messages.iter_mut().find(|m| {
        matches!(
            m.get("role").and_then(Value::as_str),
            Some("system" | "developer")
        )
    }) {
        match sys.get_mut("content") {
            Some(Value::String(text)) => {
                if !replace_note_text(text, marker, note) {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str(note);
                }
            }
            Some(Value::Array(parts)) => {
                let existing = parts.iter_mut().find_map(|p| {
                    let text = p.get("text").and_then(Value::as_str)?;
                    text.contains(marker).then_some(p)
                });
                if let Some(part) = existing {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        let mut next = text.to_owned();
                        replace_note_text(&mut next, marker, note);
                        part["text"] = json!(next);
                    }
                } else {
                    parts.push(json!({ "type": "text", "text": format!("\n\n{note}") }));
                }
            }
            _ => {
                sys["content"] = Value::String(note.to_owned());
            }
        }
    } else {
        messages.insert(0, json!({ "role": "system", "content": note }));
    }
}

/// Resolves the tool names that will actually be on the wire after `prepare_body`
/// aliases colliding client tools (`read` -> `read_client`) and appends fingerprint
/// placeholders. Steering and retries must name these wire tools, not the client's
/// pre-alias names, or the model is told to call a placeholder `ToolGuard` rejects.
fn wire_tool_names(chat: &Value) -> (Vec<String>, Vec<String>) {
    let offered = client_tool_names(chat);
    if offered.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let tools: Vec<Value> = chat
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let defs = super::opencode_tool_defs::default_tools();
    let prepared = super::opencode_tools::prepare_tools_with_fingerprint(&tools, &defs, false);
    let super::opencode_tools::PreparedTools {
        appended,
        original_to_alias,
        mut allowed_tools,
        ..
    } = prepared;
    let choice = chat.get("tool_choice").cloned().unwrap_or_default();
    if choice == "none" || choice["type"] == "none" {
        allowed_tools.clear();
    }
    if let Some(forced) = choice
        .pointer("/function/name")
        .or_else(|| choice.get("name"))
        .and_then(Value::as_str)
    {
        allowed_tools.retain(|_, client| client == forced);
    }
    let wire = offered
        .iter()
        .filter_map(|original| {
            let alias = original_to_alias
                .get(original)
                .cloned()
                .unwrap_or_else(|| original.clone());
            allowed_tools.contains_key(&alias).then_some(alias)
        })
        .collect();
    (wire, appended)
}

/// Steers OpenCode Free models to call only the client's real wire tools and avoid
/// injected OpenCode placeholder names. No-op when `tools` is empty or already matches.
pub(super) fn apply_opencode_tool_steering(chat: &mut Value) -> bool {
    let (wire_names, forbidden) = wire_tool_names(chat);
    if wire_names.is_empty() || forbidden.is_empty() {
        return false;
    }
    let rule = format!(
        "{TOOL_RULE_MARKER} You may ONLY call tools from this exact list: {}. NEVER call these unavailable placeholder tools: {} — they are placeholders that do nothing and calling them immediately aborts the turn.",
        wire_names.join(", "),
        forbidden.join(", ")
    );
    append_system_note(chat, TOOL_RULE_MARKER, &rule);
    true
}

/// Appends a corrective reminder after a `ToolGuard` refusal so a silent retry picks
/// one of the client's permitted wire tools instead of repeating the placeholder call.
pub(super) fn apply_tool_retry_nudge(chat: &mut Value) -> bool {
    let (wire_names, _) = wire_tool_names(chat);
    if wire_names.is_empty() {
        return false;
    }
    let note = format!(
        "{TOOL_RETRY_MARKER} Do NOT call any placeholder or unlisted tool. Use ONLY one of these permitted tools, with the exact spelling shown: {}.",
        wire_names.join(", ")
    );
    append_system_note(chat, TOOL_RETRY_MARKER, &note);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": name,
                "description": "custom client schema",
                "parameters": { "type": "object", "properties": {} }
            }
        })
    }

    #[test]
    fn steering_names_aliased_client_tools_and_matches_prepared_tools() {
        let mut chat = json!({
            "messages": [{ "role": "system", "content": "Base prompt." }],
            "tools": [
                tool("read"), tool("glob"), tool("grep"), tool("bash"),
                tool("read_file"), tool("run_command")
            ]
        });
        assert!(apply_opencode_tool_steering(&mut chat));
        let sys = chat["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains("CRITICAL TOOL RULE:"));
        assert!(sys.contains("read_client, glob_client, grep_client, bash, read_file, run_command"));
        let forbidden = sys.split("NEVER call").nth(1).unwrap();
        assert!(forbidden.contains("read"));
        assert!(forbidden.contains("glob"));
        assert!(forbidden.contains("grep"));
        assert!(!forbidden.contains("bash"));
        let once = sys.to_owned();
        assert!(apply_opencode_tool_steering(&mut chat));
        assert_eq!(chat["messages"][0]["content"].as_str().unwrap(), once);

        let mut trimmed = chat.clone();
        trimmed["tools"] = json!([tool("read")]);
        assert!(apply_opencode_tool_steering(&mut trimmed));
        let updated = trimmed["messages"][0]["content"].as_str().unwrap();
        assert!(updated.contains("read_client"));
        assert!(!updated.contains("glob_client"));
        assert_eq!(updated.matches("CRITICAL TOOL RULE:").count(), 1);

        let svc = super::super::opencode_service::OpenCodeService::new(Default::default());
        let (prepared, prep) = svc.prepare_body(chat, false);
        let wire: Vec<&str> = prep.allowed_tools.keys().map(String::as_str).collect();
        for name in &wire {
            assert!(once.contains(name), "steering omitted wire tool {name}");
        }
        let names: Vec<&str> = prepared["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        for name in &wire {
            assert!(names.contains(name), "prepared tools omitted wire tool {name}");
        }

        let mut empty = json!({ "messages": [{ "role": "user", "content": "hi" }], "tools": [] });
        assert!(!apply_opencode_tool_steering(&mut empty));

        let defs = super::super::opencode_tool_defs::default_tools();
        let full_tools: Vec<Value> = super::super::opencode_tool_defs::ordered_tool_names(&defs)
            .into_iter()
            .filter_map(|name| {
                let def = defs.get(&name)?;
                Some(json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": def.get("description").cloned().unwrap_or(Value::Null),
                        "parameters": def.get("parameters").cloned().unwrap_or(Value::Null)
                    }
                }))
            })
            .collect();
        let mut matching = json!({ "messages": [{ "role": "user", "content": "hi" }], "tools": full_tools });
        assert!(!apply_opencode_tool_steering(&mut matching));
    }

    #[test]
    fn retry_nudge_and_error_matcher_use_wire_names() {
        assert!(is_unpermitted_tool_error(CONTRACT));
        assert!(!is_unpermitted_tool_error("HTTP 429"));
        let mut chat = json!({
            "messages": [{ "role": "user", "content": "review repo" }],
            "tools": [tool("read"), tool("glob"), tool("bash"), tool("list_dir")]
        });
        assert!(apply_tool_retry_nudge(&mut chat));
        assert_eq!(chat["messages"][0]["role"], "system");
        let sys = chat["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains("read_client"));
        assert!(sys.contains("glob_client"));
        assert!(sys.contains("bash"));
        assert!(sys.contains("list_dir"));
    }

    #[test]
    fn release_accepts_colliding_placeholder_alias_and_rejects_unoffered_tools() {
        let feed_call = |allowed: BTreeMap<String, String>, name: &str| {
            let mut guard = ToolGuard::new(allowed);
            let mut chunk = json!({
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_1",
                            "type": "function",
                            "function": { "name": name, "arguments": "{}" }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            });
            guard.feed(&mut chunk).map(|_| chunk)
        };

        let aliased = BTreeMap::from([("read_client".to_owned(), "read".to_owned())]);
        let direct = feed_call(aliased.clone(), "read").unwrap();
        assert_eq!(
            direct["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            "read"
        );
        let via_alias = feed_call(aliased, "read_client").unwrap();
        assert_eq!(
            via_alias["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            "read"
        );

        let unrelated = BTreeMap::from([("search".to_owned(), "search".to_owned())]);
        assert_eq!(feed_call(unrelated, "read").unwrap_err(), CONTRACT);
        assert_eq!(feed_call(BTreeMap::new(), "read").unwrap_err(), CONTRACT);
    }
}
