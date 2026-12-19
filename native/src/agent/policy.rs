//! Pure Agent project preferences, trust classification, and chain summary policies.
//! Never reads files, executes commands, or emits credentials.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

const MAX_TEXT_BYTES: usize = 32_000;
const MAX_TOTAL_BYTES: usize = 128_000;
const MAX_TEMPLATES: usize = 50;
const MAX_NAME_UTF16: usize = 80;
const MAX_AGENT_FILES: usize = 8;
const MAX_AGENT_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_FILE_NAME_UTF16: usize = 255;
const EMPTY_CHAIN_REASON: &str =
    "No enabled, permitted tool-capable models are available in this chain.";

static INSTRUCTIONS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|/)(?:AGENTS|CLAUDE)\.md$").expect("valid regex"));
static SOURCE_TEMPLATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|/)(?:commands?/[^\r\n]*\.md|skills/[^\r\n]*/SKILL\.md)$")
        .expect("valid regex")
});
static TEMPLATE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_-]{1,80}$").expect("valid regex"));
static MIME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w.+-]+/[\w.+-]+$").expect("valid regex"));
static SHA256_HEX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-f0-9]{64}$").expect("valid regex"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainMember {
    context: f64,
    output: f64,
    is_free: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ValidateProjectPreferences {
        revision: Value,
        current_revision: String,
        instructions: Value,
        templates: Value,
    },
    IsProjectSource {
        path: String,
        bytes: u64,
    },
    TrustBehavior {
        path: String,
    },
    ChainSummary {
        name: String,
        description: String,
        step_names: Vec<String>,
        members: Vec<ChainMember>,
    },
    ValidateAttachments {
        present: bool,
        files: Value,
    },
    ValidatePendingTurns {
        value: Value,
    },
}

fn is_unsafe_tag(v: &Value) -> bool {
    matches!(v.as_str(), Some("busy" | "delegated" | "gap" | "foreign"))
}

fn is_saved_file(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    let hash_ok = obj
        .get("hash")
        .and_then(Value::as_str)
        .is_some_and(|s| SHA256_HEX_RE.is_match(s));
    let mode_ok = obj
        .get("mode")
        .and_then(Value::as_f64)
        .is_some_and(|n| n.is_finite() && n.fract() == 0.0);
    hash_ok && mode_ok
}

fn is_valid_backup(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    let Some(files) = obj.get("files").and_then(Value::as_object) else {
        return false;
    };
    if !files.values().all(is_saved_file) {
        return false;
    }
    let Some(excluded) = obj.get("excluded").and_then(Value::as_array) else {
        return false;
    };
    excluded.iter().all(Value::is_string)
}

fn is_valid_file_change(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    let basic = obj.get("file").is_some_and(Value::is_string)
        && obj.get("status").is_some_and(Value::is_string)
        && obj.get("patch").is_some_and(Value::is_string)
        && obj
            .get("additions")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
        && obj
            .get("deletions")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite);
    if !basic {
        return false;
    }
    let hash_only_ok = obj.get("hashOnly").is_none_or(|x| x == &Value::Bool(true));
    let after_ok = match obj.get("after") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => SHA256_HEX_RE.is_match(s),
        _ => false,
    };
    let before_ok = match obj.get("before") {
        None | Some(Value::Null) => true,
        Some(b) => is_saved_file(b),
    };
    hash_only_ok && after_ok && before_ok
}

fn validate_pending_turns(value: &Value) -> Value {
    if let Some(obj) = value.as_object()
        && !obj.contains_key("version")
        && is_valid_backup(value)
    {
        return json!({ "ok": true, "legacy": true });
    }
    let Some(obj) = value.as_object() else {
        return json!({ "ok": false });
    };
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return json!({ "ok": false });
    }
    if let Some(backup) = obj.get("backup")
        && !is_valid_backup(backup)
    {
        return json!({ "ok": false });
    }
    if obj.get("turnMessage").is_some_and(|v| !v.is_string()) {
        return json!({ "ok": false });
    }
    if obj.get("unsafeTurn").is_some_and(|v| !is_unsafe_tag(v)) {
        return json!({ "ok": false });
    }
    let Some(completions) = obj.get("completions").and_then(Value::as_array) else {
        return json!({ "ok": false });
    };
    for c in completions {
        let Some(co) = c.as_object() else {
            return json!({ "ok": false });
        };
        let id_ok = co
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let at_ok = co
            .get("at")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite);
        let msg_ok = co.get("message").is_none_or(Value::is_string);
        let nb_ok = co
            .get("noBackup")
            .is_none_or(|v| v.as_str() == Some("off") || is_unsafe_tag(v));
        let files_ok = co
            .get("files")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().all(is_valid_file_change));
        if !(id_ok && at_ok && msg_ok && nb_ok && files_ok) {
            return json!({ "ok": false });
        }
    }
    json!({ "ok": true, "legacy": false })
}

fn canonical_base64_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let b64_val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let data_end = bytes.len() - pad;
    if data_end == 0 {
        return None;
    }
    for &b in &bytes[..data_end] {
        b64_val(b)?;
    }
    if pad == 1 && (b64_val(bytes[data_end - 1])? & 0x03) != 0 {
        return None;
    }
    if pad == 2 && (b64_val(bytes[data_end - 1])? & 0x0f) != 0 {
        return None;
    }
    Some((bytes.len() / 4) * 3 - pad)
}

fn validate_attachments(present: bool, files: &Value) -> Value {
    if !present {
        return json!({ "ok": true, "normalized": [] });
    }
    let Some(items) = files.as_array() else {
        return json!({
            "ok": false,
            "error": format!("Attach up to {MAX_AGENT_FILES} files per message.")
        });
    };
    if items.len() > MAX_AGENT_FILES {
        return json!({
            "ok": false,
            "error": format!("Attach up to {MAX_AGENT_FILES} files per message.")
        });
    }
    let mut total: usize = 0;
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return json!({
                "ok": false,
                "error": "Each attachment needs a valid file name."
            });
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            return json!({
                "ok": false,
                "error": "Each attachment needs a valid file name."
            });
        };
        if name.trim().is_empty()
            || name.encode_utf16().count() > MAX_FILE_NAME_UTF16
            || has_ascii_control(name)
        {
            return json!({
                "ok": false,
                "error": "Each attachment needs a valid file name."
            });
        }
        let Some(mime) = obj.get("mime").and_then(Value::as_str) else {
            return json!({
                "ok": false,
                "error": "Each attachment needs a valid file type."
            });
        };
        if !MIME_RE.is_match(mime) {
            return json!({
                "ok": false,
                "error": "Each attachment needs a valid file type."
            });
        }
        let Some(data) = obj.get("data").and_then(Value::as_str) else {
            return json!({
                "ok": false,
                "error": "An attachment contains invalid file data."
            });
        };
        let Some(decoded_len) = canonical_base64_len(data) else {
            return json!({
                "ok": false,
                "error": "An attachment contains invalid file data."
            });
        };
        total = total.saturating_add(decoded_len);
        if total > MAX_AGENT_FILE_BYTES {
            return json!({
                "ok": false,
                "error": "Attachments must total 10 MiB or less per message."
            });
        }
        normalized.push(json!({
            "name": name,
            "mime": mime.to_lowercase(),
        }));
    }
    json!({ "ok": true, "normalized": normalized })
}

fn has_ascii_control(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x1f)
}

fn validate_project(
    revision: &Value,
    current_revision: &str,
    instructions: &Value,
    templates: &Value,
) -> Value {
    if revision.as_str() != Some(current_revision) {
        return json!({
            "ok": false,
            "error": "Project preferences changed. Refresh before saving again."
        });
    }
    let Some(instructions) = instructions.as_str() else {
        return json!({
            "ok": false,
            "error": "Instructions must be text of up to 32,000 bytes."
        });
    };
    if instructions.len() > MAX_TEXT_BYTES || instructions.contains('\0') {
        return json!({
            "ok": false,
            "error": "Instructions must be text of up to 32,000 bytes."
        });
    }
    let Some(items) = templates.as_array() else {
        return json!({
            "ok": false,
            "error": "Save up to 50 commands and skills."
        });
    };
    if items.len() > MAX_TEMPLATES {
        return json!({
            "ok": false,
            "error": "Save up to 50 commands and skills."
        });
    }

    let mut seen = HashSet::new();
    let mut total_bytes = instructions.len();
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        };
        let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        };
        if kind != "command" && kind != "skill" {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        }
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        };
        let trimmed_name = name.trim();
        if trimmed_name.is_empty()
            || name.encode_utf16().count() > MAX_NAME_UTF16
            || has_ascii_control(name)
        {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        }
        let Some(text) = obj.get("text").and_then(Value::as_str) else {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        };
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES || text.contains('\0') {
            return json!({
                "ok": false,
                "error": "Each command or skill needs a name and text (up to 32,000 bytes)."
            });
        }
        let key = format!("{kind}:{}", trimmed_name.to_lowercase());
        if !seen.insert(key) {
            return json!({
                "ok": false,
                "error": "Command and skill names must be unique within their kind."
            });
        }
        total_bytes += text.len();
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| TEMPLATE_ID_RE.is_match(s))
            .map(Value::from)
            .unwrap_or(Value::Null);
        normalized.push(json!({
            "id": id,
            "kind": kind,
            "name": trimmed_name,
            "text": text,
        }));
    }
    if total_bytes > MAX_TOTAL_BYTES {
        return json!({
            "ok": false,
            "error": "Project text must total 128,000 bytes or less."
        });
    }
    json!({ "ok": true, "templates": normalized })
}

fn chain_summary(
    name: String,
    description: String,
    step_names: Vec<String>,
    members: Vec<ChainMember>,
) -> Value {
    let usable = !members.is_empty();
    let context = if usable {
        members
            .iter()
            .map(|m| {
                if m.context > 0.0 {
                    m.context
                } else {
                    MAX_TEXT_BYTES as f64
                }
            })
            .fold(f64::INFINITY, f64::min)
    } else {
        MAX_TEXT_BYTES as f64
    };
    let mut output: Option<f64> = None;
    for m in &members {
        if m.output > 0.0 {
            output = Some(match output {
                Some(cur) => cur.min(m.output),
                None => m.output,
            });
        }
    }
    let free = members.iter().any(|m| m.is_free);
    json!({
        "id": name,
        "name": name,
        "provider": "Model chains",
        "context": context,
        "output": output.unwrap_or(0.0),
        "reasoning": false,
        "efforts": [],
        "usable": usable,
        "reason": if usable { "" } else { EMPTY_CHAIN_REASON },
        "members": step_names,
        "description": description,
        "free": free,
    })
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ValidateProjectPreferences {
            revision,
            current_revision,
            instructions,
            templates,
        } => validate_project(&revision, &current_revision, &instructions, &templates),
        Request::IsProjectSource { path, bytes } => {
            let matched = bytes <= MAX_TEXT_BYTES as u64
                && (INSTRUCTIONS_RE.is_match(&path) || SOURCE_TEMPLATE_RE.is_match(&path));
            json!({ "match": matched })
        }
        Request::TrustBehavior { path } => {
            let is_instructions = INSTRUCTIONS_RE.is_match(&path);
            json!({
                "instructions": is_instructions,
                "behavior": if is_instructions { "instructions" } else { "disabled" }
            })
        }
        Request::ChainSummary {
            name,
            description,
            step_names,
            members,
        } => chain_summary(name, description, step_names, members),
        Request::ValidateAttachments { present, files } => validate_attachments(present, &files),
        Request::ValidatePendingTurns { value } => validate_pending_turns(&value),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn validates_project_sources_trust_and_chain_summary() {
        let ok = eval(json!({
            "op": "validate_project_preferences",
            "revision": "rev1",
            "current_revision": "rev1",
            "instructions": "be careful",
            "templates": [{ "id": "tpl_1", "kind": "command", "name": " Test ", "text": "run" }]
        }));
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["templates"][0]["id"], "tpl_1");
        assert_eq!(ok["templates"][0]["name"], "Test");

        let stale = eval(json!({
            "op": "validate_project_preferences",
            "revision": "old",
            "current_revision": "rev1",
            "instructions": "",
            "templates": []
        }));
        assert_eq!(stale["ok"], false);

        assert_eq!(
            eval(json!({"op":"is_project_source","path":"docs/AGENTS.md","bytes":100}))["match"],
            true
        );
        assert_eq!(
            eval(
                json!({"op":"is_project_source","path":".claude/skills/foo/SKILL.md","bytes":100})
            )["match"],
            true
        );
        assert_eq!(
            eval(json!({"op":"is_project_source","path":"opencode.json","bytes":100}))["match"],
            false
        );
        assert_eq!(
            eval(json!({"op":"trust_behavior","path":"nested/CLAUDE.md"}))["behavior"],
            "instructions"
        );
        assert_eq!(
            eval(json!({"op":"trust_behavior","path":".opencode/settings.json"}))["behavior"],
            "disabled"
        );
        let summary = eval(json!({
            "op": "chain_summary",
            "name": "fast",
            "description": "",
            "step_names": ["auto"],
            "members": [
                { "context": 64000, "output": 8192, "is_free": false },
                { "context": 0, "output": 4096, "is_free": true }
            ]
        }));
        assert_eq!(summary["context"], 32000.0);
        assert_eq!(summary["output"], 4096.0);
        assert_eq!(summary["usable"], true);
        assert_eq!(summary["free"], true);

        let att_ok = eval(json!({
            "op": "validate_attachments",
            "present": true,
            "files": [{ "name": "notes.txt", "mime": "Text/Plain", "data": "AA==" }]
        }));
        assert_eq!(att_ok["ok"], true);
        assert_eq!(att_ok["normalized"][0]["mime"], "text/plain");
        let att_noncanonical = eval(json!({
            "op": "validate_attachments",
            "present": true,
            "files": [{ "name": "notes.txt", "mime": "text/plain", "data": "AB==" }]
        }));
        assert_eq!(att_noncanonical["ok"], false);
    }
}
