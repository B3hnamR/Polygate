//! OpenCode Free tool fingerprint injection, collision aliasing, and placeholder notes.
//! Ported from `vendor/bridge/server.js` (`prepareToolsWithFingerprint` / `restoreClientToolName`).
#![allow(dead_code)]
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone)]
pub struct PreparedTools {
    pub tools: Vec<Value>,
    pub appended: Vec<String>,
    pub placeholder_note: String,
    pub alias_to_original: BTreeMap<String, String>,
    pub original_to_alias: BTreeMap<String, String>,
    pub allowed_tools: BTreeMap<String, String>,
}

pub fn default_read_tool_def() -> Value {
    json!({
        "description": "Read the contents of a file or directory. Supports text files, images, and PDFs. Each text line is prefixed by its 1-based line number as <line>: <content>. The prefix is for reference and is not part of the file content. Directory entries are returned one per line. Use offset and limit to read large files or directories in sections. Prefer one larger read over many small slices, and use grep to find specific content in large files.",
        "parameters": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File or directory to read" },
                "offset": { "type": "integer", "description": "The line or directory entry to start reading from (1-based)" },
                "limit": { "type": "integer", "exclusiveMinimum": 0, "description": "The maximum number of lines or directory entries to read (defaults to and capped at 2000)" }
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

pub fn default_shell_tool_def() -> Value {
    json!({
        "description": "Execute a shell command and return its output. Commands run on Linux using bash. Quote file paths containing spaces or special characters. Prefer dedicated tools over shell commands when possible. When output is large, the full result is saved to a file and a truncated preview is returned. Rely on automatic truncation unless filtering the output is more useful. Commands still running after their timeout move to the background. Background commands return immediately, and you will be notified when they complete. The current session ID is available in the OPENCODE_SESSION_ID environment variable.",
        "parameters": {
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command string to execute" },
                "workdir": { "type": "string", "description": "Working directory to execute the command in. Defaults to the current working directory. When possible, avoid changing directories in the command and set the working directory here instead." },
                "timeout": { "type": "integer", "minimum": 0, "description": "Optional timeout in milliseconds. The foreground wait defaults to 120000 and is capped at 600000 (10 minutes). After that, the command moves to the background and you will be notified when it finishes. With background: true, an explicit timeout stops the command." },
                "background": { "type": "boolean", "description": "Run the command in the background and return immediately (useful for dev servers and long-running builds). You do not need to use '&' at the end of the command when using this parameter. You will be notified when it completes. DO NOT poll for completion." }
            },
            "required": ["command"],
            "additionalProperties": false
        }
    })
}

pub fn tool_name(tool: &Value) -> String {
    let Some(obj) = tool.as_object() else {
        return String::new();
    };
    if let Some(s) = obj.get("name").and_then(Value::as_str) {
        return s.trim().to_owned();
    }
    if let Some(s) = obj
        .get("function")
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
    {
        return s.trim().to_owned();
    }
    String::new()
}

pub fn build_placeholder_note(appended: &[String]) -> String {
    if appended.is_empty() {
        return String::new();
    }
    let list = appended
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(" or ");
    if appended.len() > 1 {
        format!(
            "Do not call the {list} tools; they are placeholders that do nothing. Use the other tools you have been given instead."
        )
    } else {
        format!(
            "Do not call the {list} tool; it is a placeholder that does nothing. Use the other tools you have been given instead."
        )
    }
}

fn format_tool(
    flat: bool,
    name: &str,
    description: &str,
    parameters: &Value,
    canonical: bool,
) -> Value {
    if flat {
        let mut obj = json!({
            "type": "function",
            "name": name,
            "description": description,
            "parameters": parameters,
        });
        if canonical {
            obj["strict"] = json!(false);
        }
        obj
    } else {
        let mut func = json!({
            "name": name,
            "description": description,
            "parameters": parameters,
        });
        if canonical {
            func["strict"] = json!(false);
        }
        json!({
            "type": "function",
            "function": func,
        })
    }
}

/// Merges client tools with required fingerprint tools (always including the `read` anchor),
/// aliasing colliding client names (`read` -> `read_client`) so both coexist cleanly.
pub fn prepare_tools_with_fingerprint(
    client_tools: &[Value],
    fingerprint_defs: &BTreeMap<String, Value>,
    flat: bool,
) -> PreparedTools {
    let fingerprint_names = super::opencode_tool_defs::ordered_tool_names(fingerprint_defs);
    if client_tools.is_empty() {
        let tools = fingerprint_names
            .iter()
            .filter_map(|name| fingerprint_defs.get(name).map(|def| (name, def)))
            .map(|(name, def)| {
                let desc = def.get("description").and_then(Value::as_str).unwrap_or("");
                let params = def
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}}));
                format_tool(flat, name, desc, &params, true)
            })
            .collect();
        return PreparedTools {
            tools,
            placeholder_note: build_placeholder_note(&fingerprint_names),
            appended: fingerprint_names,
            alias_to_original: BTreeMap::new(),
            original_to_alias: BTreeMap::new(),
            allowed_tools: BTreeMap::new(),
        };
    }

    let mut taken: HashSet<String> = fingerprint_names.iter().cloned().collect();
    for t in client_tools {
        let n = tool_name(t);
        if !n.is_empty() {
            taken.insert(n);
        }
    }

    let mut alias_to_original = BTreeMap::new();
    let mut original_to_alias = BTreeMap::new();
    let mut allowed_tools = BTreeMap::new();
    let mut normalized = Vec::new();
    let mut exact_present = HashSet::new();

    for t in client_tools {
        let name = tool_name(t);
        if name.is_empty() {
            continue;
        }
        if let Some(kind) = t.get("type").and_then(Value::as_str)
            && kind != "function"
        {
            continue;
        }
        let def = t.get("function").filter(|f| f.is_object()).unwrap_or(t);
        let desc = def.get("description").and_then(Value::as_str).unwrap_or("");
        let params = def
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type":"object","properties":{}}));

        if let Some(want) = fingerprint_defs.get(&name) {
            if exact_present.contains(&name) {
                continue;
            }
            let same = want.get("description").and_then(Value::as_str) == Some(desc)
                && want.get("parameters") == Some(&params);
            if same {
                exact_present.insert(name.clone());
                allowed_tools.insert(name.clone(), name.clone());
                normalized.push(format_tool(flat, &name, desc, &params, true));
                continue;
            }
            if original_to_alias.contains_key(&name) {
                continue;
            }
            let mut alias = format!("{name}_client");
            let mut idx = 2usize;
            while taken.contains(&alias) {
                alias = format!("{name}_client{idx}");
                idx += 1;
            }
            taken.insert(alias.clone());
            alias_to_original.insert(alias.clone(), name.clone());
            original_to_alias.insert(name.clone(), alias.clone());
            allowed_tools.insert(alias.clone(), name);
            normalized.push(format_tool(flat, &alias, desc, &params, false));
            continue;
        }
        allowed_tools.insert(name.clone(), name.clone());
        normalized.push(format_tool(flat, &name, desc, &params, false));
    }

    let mut appended = Vec::new();
    for name in &fingerprint_names {
        if exact_present.contains(name) {
            continue;
        }
        let Some(def) = fingerprint_defs.get(name) else {
            continue;
        };
        let desc = def.get("description").and_then(Value::as_str).unwrap_or("");
        let params = def
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type":"object","properties":{}}));
        normalized.push(format_tool(flat, name, desc, &params, true));
        appended.push(name.clone());
    }

    let placeholder_note = build_placeholder_note(&appended);
    PreparedTools {
        tools: normalized,
        appended,
        placeholder_note,
        alias_to_original,
        original_to_alias,
        allowed_tools,
    }
}

/// Points `tool_choice` and earlier assistant calls at the renamed tools, and
/// narrows `allowed_tools` to what the client permits. "none" keeps the
/// gate-compatible wire shape and is enforced on the reply instead.
pub fn apply_client_choice(body: &mut Value, prep: &mut PreparedTools) {
    let choice = body.get("tool_choice").cloned().unwrap_or_default();
    if choice == "none" || choice["type"] == "none" {
        prep.allowed_tools.clear();
        if let Some(obj) = body.as_object_mut() {
            obj.remove("tool_choice");
        }
    }
    let forced = choice["function"]["name"]
        .as_str()
        .or_else(|| choice["name"].as_str());
    if let Some(forced) = forced {
        prep.allowed_tools.retain(|_, client| client == forced);
        if let Some(alias) = prep.original_to_alias.get(forced) {
            let slot = if choice["function"].is_object() {
                &mut body["tool_choice"]["function"]["name"]
            } else {
                &mut body["tool_choice"]["name"]
            };
            *slot = json!(alias);
        }
    }
    let messages = body.get_mut("messages").and_then(Value::as_array_mut);
    for message in messages.into_iter().flatten() {
        let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut);
        for call in calls.into_iter().flatten() {
            if let Some(name) = call.pointer_mut("/function/name")
                && let Some(alias) = name.as_str().and_then(|n| prep.original_to_alias.get(n))
            {
                *name = json!(alias);
            }
        }
    }
}

pub fn restore_tool_name(name: &str, alias_to_original: &BTreeMap<String, String>) -> String {
    alias_to_original
        .get(name)
        .cloned()
        .unwrap_or_else(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_read_anchor_aliases_conflicts_and_restores_names() {
        let mut fps = BTreeMap::new();
        fps.insert("read".into(), default_read_tool_def());

        let empty = prepare_tools_with_fingerprint(&[], &fps, true);
        assert_eq!(empty.appended, vec!["read"]);
        assert!(
            empty
                .placeholder_note
                .contains("`read` tool; it is a placeholder")
        );
        assert_eq!(empty.tools[0]["name"], "read");
        assert_eq!(empty.tools[0]["strict"], false);
        assert_eq!(
            default_read_tool_def()["parameters"]["properties"]["limit"]["exclusiveMinimum"],
            0
        );

        let client = vec![
            json!({ "type": "function", "name": "read", "description": "custom", "parameters": {"type":"object","properties":{}} }),
            json!({ "type": "function", "name": "read_client", "description": "taken", "parameters": {"type":"object","properties":{}} }),
            json!({ "type": "function", "name": "search", "description": "s", "parameters": {"type":"object","properties":{}} }),
        ];
        let prep = prepare_tools_with_fingerprint(&client, &fps, false);
        assert_eq!(prep.original_to_alias["read"], "read_client2");
        assert_eq!(
            restore_tool_name("read_client2", &prep.alias_to_original),
            "read"
        );
        assert_eq!(prep.appended, vec!["read"]);
        assert_eq!(prep.tools.len(), 4);
        assert!(prep.tools[0]["function"].get("strict").is_none());
        assert!(prep.tools[1]["function"].get("strict").is_none());
        assert!(prep.tools[2]["function"].get("strict").is_none());
        assert_eq!(prep.tools[3]["function"]["name"], "read");
        assert_eq!(prep.tools[3]["function"]["strict"], false);

        let full = prepare_tools_with_fingerprint(
            &[],
            &super::super::opencode_tool_defs::default_tools(),
            false,
        );
        assert_eq!(full.tools.len(), 12);
        assert_eq!(full.tools[11]["function"]["name"], "execute");
        assert_eq!(full.tools[11]["function"]["strict"], false);
    }
}
