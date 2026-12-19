//! Pure Freebuff device-worker identity derivation, config checks, and tool manifests.
//! Never receives bearer tokens or executes filesystem/command operations.
use regex::Regex;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

static UUID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("valid regex")
});
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,200}$").expect("valid regex"));
static DRIVE_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z]:").expect("valid regex"));
static RESERVED_WIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)").expect("valid regex")
});
const PLAN_MODE_REFUSAL: &str = "Plan mode cannot change files. Present the plan instead.";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    DeviceIdentity {
        sha256_hex: String,
    },
    FolderBinding {
        api_host: String,
        account_id: String,
        install_id: String,
        folder_path: String,
        dev: String,
        ino: String,
    },
    ValidateConfig {
        enabled: bool,
        device_id: String,
        binding_id: String,
        cwd: String,
        cwd_is_abs: bool,
        cwd_is_dir: bool,
        project_id: String,
    },
    ToolManifest {
        safety_mode: String,
    },
    ValidateRelPath {
        rel: String,
        is_abs: bool,
        is_win32: bool,
    },
    GateOperation {
        method: String,
        tool_name: String,
        safety_mode: String,
        scope_mode: String,
    },
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn format_identity(hex: &str) -> String {
    let slice = |start: usize, end: usize| hex.get(start..end).unwrap_or("");
    format!(
        "{}-{}-4{}-a{}-{}",
        slice(0, 8),
        slice(8, 12),
        slice(13, 16),
        slice(17, 20),
        slice(20, 32)
    )
}

fn binding_part(id: &str) -> Value {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    if let Ok(n) = id.trim().parse::<i64>()
        && (n.unsigned_abs() as f64) <= MAX_SAFE
    {
        return json!(n);
    }
    Value::String(id.to_owned())
}

fn manifest(full_tools: bool) -> Value {
    let mut tools = vec![
        json!({
            "name": "read_file",
            "description": "Read small text files under the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": { "filePaths": { "type": "array", "items": { "type": "string" } } },
                "required": ["filePaths"],
            },
            "endsAgentStep": false,
        }),
        json!({
            "name": "read_image",
            "description": "Read an image file inside the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": { "filePath": { "type": "string" } },
                "required": ["filePath"],
            },
            "endsAgentStep": false,
        }),
        json!({
            "name": "list_directory",
            "description": "List entries under a directory inside the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": [],
            },
            "endsAgentStep": false,
        }),
        json!({
            "name": "glob",
            "description": "Match relative file patterns inside the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "cwd": { "type": "string" },
                    "max_results": { "type": "number" },
                },
                "required": ["pattern"],
            },
            "endsAgentStep": false,
        }),
        json!({
            "name": "code_search",
            "description": "Search text or regex inside files under the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "cwd": { "type": "string" },
                    "max_results": { "type": "number" },
                },
                "required": ["pattern"],
            },
            "endsAgentStep": false,
        }),
    ];
    if full_tools {
        tools.push(json!({
            "name": "write_file",
            "description": "Write or overwrite a file strictly inside the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" }, "content": { "type": "string" } },
                "required": ["path", "content"],
            },
            "endsAgentStep": false,
        }));
        tools.push(json!({
            "name": "str_replace",
            "description": "Replace text strictly inside a file in the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_str": { "type": "string" },
                    "new_str": { "type": "string" },
                },
                "required": ["path", "old_str", "new_str"],
            },
            "endsAgentStep": false,
        }));
        tools.push(json!({
            "name": "run_terminal_command",
            "description": "Run a bounded command inside the bound folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "cwd": { "type": "string" },
                    "timeout_seconds": { "type": "number" },
                },
                "required": ["command"],
            },
            "endsAgentStep": false,
        }));
    }
    Value::Array(tools)
}

pub(super) fn run(req: Request) -> Value {
    match req {
        Request::DeviceIdentity { sha256_hex } => {
            json!({ "id": format_identity(&sha256_hex) })
        }
        Request::FolderBinding {
            api_host,
            account_id,
            install_id,
            folder_path,
            dev,
            ino,
        } => {
            let trimmed_host = api_host.trim_end_matches('/');
            let payload = json!([
                trimmed_host,
                account_id,
                install_id,
                folder_path,
                binding_part(&dev),
                binding_part(&ino),
            ]);
            let serialized = serde_json::to_string(&payload).unwrap_or_default();
            let sum = digest(&SHA256, serialized.as_bytes());
            json!({ "binding_id": format_identity(&hex_lower(sum.as_ref())) })
        }
        Request::ValidateConfig {
            enabled,
            device_id,
            binding_id,
            cwd,
            cwd_is_abs,
            cwd_is_dir,
            project_id,
        } => {
            if !enabled {
                return json!({ "ok": true });
            }
            if !UUID_RE.is_match(device_id.trim()) {
                return json!({ "ok": false, "error": "deviceWorker.deviceId must be a UUID" });
            }
            if !UUID_RE.is_match(binding_id.trim()) {
                return json!({ "ok": false, "error": "deviceWorker.bindingId must be a UUID" });
            }
            if cwd.trim().is_empty() || !cwd_is_abs {
                return json!({ "ok": false, "error": "deviceWorker.cwd must be an absolute path" });
            }
            if !cwd_is_dir {
                return json!({ "ok": false, "error": "deviceWorker.cwd must be an existing directory" });
            }
            if project_id.is_empty() || !PROJECT_ID_RE.is_match(&project_id) {
                return json!({ "ok": false, "error": "deviceWorker.projectId must be 1\u{2013}200 alphanumeric/-/_ characters" });
            }
            json!({ "ok": true })
        }
        Request::ToolManifest { safety_mode } => {
            json!({ "tools": manifest(safety_mode == "full_tools") })
        }
        Request::ValidateRelPath {
            rel,
            is_abs,
            is_win32,
        } => {
            if rel.is_empty() || rel.encode_utf16().count() > 512 || rel.contains('\0') {
                return json!({ "ok": false, "error": "invalid path" });
            }
            if is_abs
                || DRIVE_PREFIX_RE.is_match(&rel)
                || rel.starts_with('/')
                || rel.starts_with('\\')
            {
                return json!({ "ok": false, "error": "absolute paths not allowed" });
            }
            let raw_parts: Vec<&str> = rel.split(['/', '\\']).collect();
            let mut parts: Vec<String> = Vec::new();
            for (i, seg) in raw_parts.iter().enumerate() {
                if seg.is_empty() {
                    if i == raw_parts.len() - 1 {
                        continue;
                    }
                    continue;
                }
                if *seg == "." || *seg == ".." {
                    return json!({ "ok": false, "error": "path escapes sandbox" });
                }
                if is_win32 && RESERVED_WIN_RE.is_match(seg) {
                    return json!({ "ok": false, "error": "reserved device name not allowed" });
                }
                parts.push((*seg).to_owned());
            }
            if parts.is_empty() {
                return json!({ "ok": false, "error": "path escapes sandbox" });
            }
            json!({ "ok": true, "parts": parts })
        }
        Request::GateOperation {
            method,
            tool_name,
            safety_mode,
            scope_mode,
        } => {
            if method == "manifest" {
                return json!({ "action": "manifest" });
            }
            if method == "receipt" {
                return json!({ "action": "receipt" });
            }
            let is_read_tool = matches!(
                tool_name.as_str(),
                "read_image"
                    | "read_files"
                    | "read_file"
                    | "list_directory"
                    | "glob"
                    | "code_search"
                    | "end_turn"
            );
            if method == "tool" && is_read_tool {
                return json!({ "action": "read_tool" });
            }
            if method != "tool" && method != "exec" {
                return json!({
                    "action": "refuse",
                    "code": "refused",
                    "message": "unsupported method"
                });
            }
            if safety_mode != "full_tools" {
                let target = if tool_name.is_empty() {
                    method.as_str()
                } else {
                    tool_name.as_str()
                };
                return json!({
                    "action": "refuse",
                    "code": "refused",
                    "message": format!("Device Worker is in Read-Only mode ({target} requires Full Local Tools mode)")
                });
            }
            if method == "tool"
                && scope_mode == "plan"
                && matches!(
                    tool_name.as_str(),
                    "write_file" | "str_replace" | "apply_patch"
                )
            {
                return json!({
                    "action": "refuse",
                    "code": Value::Null,
                    "message": PLAN_MODE_REFUSAL
                });
            }
            json!({ "action": "execute" })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_identity_validates_config_and_builds_manifests() {
        let id = run(Request::DeviceIdentity {
            sha256_hex: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
        });
        assert_eq!(id["id"], "01234567-89ab-4def-a123-456789abcdef");

        let ro = run(Request::ToolManifest {
            safety_mode: "read_only".to_owned(),
        });
        assert_eq!(ro["tools"].as_array().unwrap().len(), 5);
        let full = run(Request::ToolManifest {
            safety_mode: "full_tools".to_owned(),
        });
        assert_eq!(full["tools"].as_array().unwrap().len(), 8);

        let bad = run(Request::ValidateConfig {
            enabled: true,
            device_id: "not-a-uuid".to_owned(),
            binding_id: "01234567-89ab-4def-a123-456789abcdef".to_owned(),
            cwd: "C:\\tmp".to_owned(),
            cwd_is_abs: true,
            cwd_is_dir: true,
            project_id: "proj_1".to_owned(),
        });
        assert_eq!(bad["ok"], false);
    }
}
