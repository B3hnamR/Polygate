//! Unified native Rust Agent tool dispatcher connecting `native_agent_loop`
//! policy checks with sandboxed `native_agent_tools` execution.
#![allow(dead_code)]
use super::native_agent_loop::AgentPolicy;
use super::native_agent_tools;
use super::native_mcp_http::agent_tool_allowed;
use super::native_server::StandaloneState;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, atomic::AtomicBool};

pub async fn execute_tool(
    workspace_root: &Path,
    policy: &AgentPolicy,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    execute_tool_with_access(workspace_root, policy, name, args, false, None).await
}

pub async fn execute_tool_with_access(
    workspace_root: &Path,
    policy: &AgentPolicy,
    name: &str,
    args: &Value,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<Value, String> {
    if !policy.tool_permitted(name) {
        return Err(format!("Tool denied by policy: {name}"));
    }
    match name {
        "read_file" | "read" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let offset = args
                .get("offset")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            if state_dir.is_some() || allow_external {
                native_agent_tools::read_file_with_access(
                    workspace_root,
                    rel,
                    offset,
                    limit,
                    allow_external,
                    state_dir,
                )
            } else {
                native_agent_tools::read_file_tool(workspace_root, rel, offset, limit)
            }
            .map_err(str::to_owned)
        }
        "write_file" | "write" | "edit_file" => {
            let rel = args["path"].as_str().ok_or("Missing path")?;
            super::native_agent_changes::apply_write_with_access(
                workspace_root,
                "",
                "",
                workspace_root,
                rel,
                name,
                args,
                false,
                allow_external,
                state_dir,
            )
        }
        "list_dir" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
            if state_dir.is_some() || allow_external {
                native_agent_tools::list_dir_with_access(
                    workspace_root,
                    rel,
                    allow_external,
                    state_dir,
                )
            } else {
                native_agent_tools::list_dir_tool(workspace_root, rel)
            }
            .map_err(str::to_owned)
        }
        "search_text" | "grep" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("");
            let subpath = args.get("path").and_then(Value::as_str).unwrap_or(".");
            let max_hits = args.get("maxHits").and_then(Value::as_u64).unwrap_or(50) as usize;
            if state_dir.is_some() || allow_external {
                native_agent_tools::search_text_with_access(
                    workspace_root,
                    subpath,
                    query,
                    max_hits,
                    allow_external,
                    state_dir,
                )
            } else {
                native_agent_tools::search_text_in_tool(workspace_root, subpath, query, max_hits)
            }
            .map_err(str::to_owned)
        }
        "run_command" => {
            let program = args.get("program").and_then(Value::as_str).unwrap_or("");
            if program.is_empty() {
                return Err("missing_program".to_owned());
            }
            let cmd_args: Vec<String> = args
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let timeout = args
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .unwrap_or(60_000);
            native_agent_tools::run_command_tool(workspace_root, program, &cmd_args, timeout)
                .await
                .map_err(str::to_owned)
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_turn_tool(
    state: &StandaloneState,
    settings: &Value,
    session_id: &str,
    turn_id: &str,
    workspace_folder: Option<&str>,
    mode: &str,
    policy: &AgentPolicy,
    tool_name: &str,
    args: &Value,
    canceled: &Arc<AtomicBool>,
) -> Result<Value, String> {
    if let Some(exposed) = tool_name.strip_prefix("mcp__") {
        let Some(spec) = state.mcp.resolve_tool(exposed) else {
            return Err(format!("Unknown MCP tool: {exposed}"));
        };
        if !agent_tool_allowed(settings, &spec.server_id, &spec.name) {
            return Err(format!("MCP tool not consented for agent: {exposed}"));
        }
        return if let Some(entry) = state.mcp.server_entry(&spec.server_id) {
            super::native_mcp_client::call_entry_tool(
                &state.backend.client,
                &entry,
                &spec.name,
                args.clone(),
            )
            .await
        } else {
            Err(format!("MCP server not found: {}", spec.server_id))
        };
    }
    let Some(folder) = workspace_folder else {
        return Err("No trusted workspace folder configured for built-in tools".to_owned());
    };
    let is_write = matches!(tool_name, "write_file" | "write" | "edit_file");
    let is_exec = tool_name == "run_command";
    let is_file = is_write
        || matches!(
            tool_name,
            "read_file" | "read" | "list_dir" | "search_text" | "grep"
        );
    if (is_write || is_exec) && mode == "plan" {
        return Err(format!("Tool '{tool_name}' is blocked in Plan mode."));
    }
    let path_arg = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let root = std::fs::canonicalize(folder).map_err(|_| "invalid_workspace")?;
    root.to_str().ok_or("invalid_workspace")?;
    let (target, is_external) = if is_file {
        match native_agent_tools::resolve_path(
            &root,
            path_arg,
            true,
            Some(&state.backend.state_dir),
        ) {
            Ok(pair) => pair,
            Err("protected_path_denied") => {
                return Err("Access to PolyGate's own state/vault directory is blocked.".to_owned());
            }
            Err(e) => return Err(e.to_owned()),
        }
    } else {
        (root.clone(), false)
    };
    let resource = target.to_str().ok_or("invalid_path")?;
    if is_external && mode != "full" {
        let saved = if mode == "rules" {
            let latest =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
            super::native_agent_input::rule(&latest, workspace_folder, "external_directory", args)
        } else {
            None
        };
        let allowed = if let Some(effect) = saved {
            effect
        } else {
            let dec = super::native_agent_approvals::request_approval(
                &state.backend.state_dir,
                session_id,
                &root,
                tool_name,
                "external_directory",
                vec![resource.to_owned()],
                &format!("Access path outside the working folder: {path_arg}"),
                args.clone(),
                canceled,
            )
            .await;
            dec != "deny"
        };
        if !allowed {
            return Err(format!("Permission denied for external path '{path_arg}'."));
        }
    }
    let needs_ask = (is_write && matches!(mode, "ask" | "rules"))
        || (is_exec && matches!(mode, "ask" | "accept-edits" | "rules"));
    let saved = if mode == "rules" {
        let latest = crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
        super::native_agent_input::rule(&latest, workspace_folder, tool_name, args)
    } else {
        None
    };
    let allowed = if let Some(effect) = saved {
        effect
    } else if needs_ask {
        let res_list = if is_file {
            vec![resource.to_owned()]
        } else {
            Vec::new()
        };
        let note = if is_exec {
            format!(
                "Run command: {}",
                args.get("program").and_then(Value::as_str).unwrap_or("")
            )
        } else {
            format!(
                "Edit file: {}",
                args.get("path").and_then(Value::as_str).unwrap_or("")
            )
        };
        let dec = super::native_agent_approvals::request_approval(
            &state.backend.state_dir,
            session_id,
            &root,
            tool_name,
            tool_name,
            res_list,
            &note,
            args.clone(),
            canceled,
        )
        .await;
        dec != "deny"
    } else {
        true
    };
    if !allowed {
        return Err(format!("Permission denied for tool '{tool_name}'."));
    }
    if canceled.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Turn canceled".into());
    }
    if std::fs::canonicalize(folder).ok().as_ref() != Some(&root)
        || (is_file
            && native_agent_tools::resolve_path(
                &root,
                path_arg,
                is_external,
                Some(&state.backend.state_dir),
            )?
            .0 != target)
    {
        return Err("Tool target changed while awaiting permission.".into());
    }
    if is_write
        && policy.tool_permitted(tool_name)
        && settings["agentBackups"] == true
        && args["path"].is_string()
    {
        return super::native_agent_changes::apply_write_with_access(
            &state.backend.state_dir,
            session_id,
            turn_id,
            &root,
            resource,
            tool_name,
            args,
            true,
            is_external,
            Some(&state.backend.state_dir),
        );
    }
    // Resolve only the approved target after the wait, with no external
    // permission for internal files. Keep the original args for project rules.
    let mut pinned;
    let input = if is_file && (!is_write || args["path"].is_string()) {
        pinned = if args.is_object() {
            args.clone()
        } else {
            json!({})
        };
        pinned["path"] = Value::String(resource.to_owned());
        &pinned
    } else {
        args
    };
    execute_tool_with_access(
        &root,
        policy,
        tool_name,
        input,
        is_external,
        Some(&state.backend.state_dir),
    )
    .await
}

pub fn built_in_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "read_file",
            "description": "Read a file in the workspace or an external path permitted by the current mode",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative workspace path or absolute path (outside paths follow permission mode)" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "write_file",
            "description": "Atomically write a file in the workspace or an external path permitted by the current mode",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative workspace path or absolute path (outside paths follow permission mode)" },
                    "content": { "type": "string", "description": "Full UTF-8 file contents" }
                },
                "required": ["path", "content"]
            }
        }),
        json!({
            "name": "edit_file",
            "description": "Replace a unique exact text match in an existing file. Include surrounding context to disambiguate.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative workspace path or absolute path (outside paths follow permission mode)" },
                    "oldText": {"type":"string","minLength":1},
                    "newText": {"type":"string"}
                },
                "required":["path","oldText","newText"]
            }
        }),
        json!({
            "name": "list_dir",
            "description": "List files inside a workspace directory or an external path permitted by the current mode",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative workspace path or absolute path (default '.', outside paths follow permission mode)" }
                }
            }
        }),
        json!({
            "name": "search_text",
            "description": "Search literal text across workspace files or an external directory permitted by the current mode",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Literal search string" },
                    "path": { "type": "string", "description": "Optional relative subdirectory or absolute path (outside paths follow permission mode)" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "run_command",
            "description": "Run a bounded command inside the workspace",
            "parameters": {
                "type": "object",
                "properties": {
                    "program": { "type": "string", "description": "Executable name or path" },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Command arguments" },
                    "timeoutMs": { "type": "integer", "description": "Timeout in milliseconds (default 60000, maximum 120000)" }
                },
                "required": ["program"]
            }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn executes_allowed_tools_and_blocks_denied_and_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let mut policy = AgentPolicy::default();
        policy.denied_tools.insert("run_command".into());

        let wrote = execute_tool(
            dir.path(),
            &policy,
            "write_file",
            &json!({ "path": "a.txt", "content": "hello world" }),
        )
        .await
        .unwrap();
        assert_eq!(wrote["bytes"], 11);

        let read = execute_tool(dir.path(), &policy, "read", &json!({ "path": "a.txt" }))
            .await
            .unwrap();
        assert_eq!(read["content"], "1: hello world");

        assert!(
            execute_tool(
                dir.path(),
                &policy,
                "run_command",
                &json!({ "program": "echo" }),
            )
            .await
            .is_err()
        );
        assert_eq!(
            execute_tool(dir.path(), &policy, "read_file", &json!({ "path": "../x" }))
                .await
                .unwrap_err(),
            "path_traversal_denied"
        );
        assert_eq!(built_in_tool_schemas().len(), 6);
    }
}
