//! Unified native Rust Agent tool dispatcher connecting `native_agent_loop`
//! policy checks with sandboxed `native_agent_tools` execution.
#![allow(dead_code)]
use super::native_agent_loop::AgentPolicy;
use super::native_agent_tools;
use serde_json::{Value, json};
use std::path::Path;

pub async fn execute_tool(
    workspace_root: &Path,
    policy: &AgentPolicy,
    name: &str,
    args: &Value,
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
            native_agent_tools::read_file_tool(workspace_root, rel, offset, limit)
                .map_err(str::to_owned)
        }
        "write_file" | "write" | "edit_file" => {
            let rel = args["path"].as_str().ok_or("Missing path")?;
            super::native_agent_changes::apply_write(
                workspace_root,
                "",
                "",
                workspace_root,
                rel,
                name,
                args,
                false,
            )
        }
        "list_dir" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
            native_agent_tools::list_dir_tool(workspace_root, rel).map_err(str::to_owned)
        }
        "search_text" | "grep" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("");
            let subpath = args.get("path").and_then(Value::as_str).unwrap_or(".");
            let max_hits = args.get("maxHits").and_then(Value::as_u64).unwrap_or(50) as usize;
            native_agent_tools::search_text_in_tool(workspace_root, subpath, query, max_hits)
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

pub fn built_in_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "read_file",
            "description": "Read a sandboxed workspace file",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path inside the workspace" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "write_file",
            "description": "Atomically write a sandboxed workspace file",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path inside the workspace" },
                    "content": { "type": "string", "description": "Full UTF-8 file contents" }
                },
                "required": ["path", "content"]
            }
        }),
        json!({
            "name": "edit_file",
            "description": "Replace a unique exact text match in an existing workspace file. Include surrounding context to disambiguate.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type":"string"},
                    "oldText": {"type":"string","minLength":1},
                    "newText": {"type":"string"}
                },
                "required":["path","oldText","newText"]
            }
        }),
        json!({
            "name": "list_dir",
            "description": "List files inside a workspace directory",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative directory path (default '.')" }
                }
            }
        }),
        json!({
            "name": "search_text",
            "description": "Search literal text across workspace files",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Literal search string" },
                    "path": { "type": "string", "description": "Optional relative subdirectory" }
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
