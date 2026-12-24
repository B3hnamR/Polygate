//! Pure-Rust port of `backend/client-sync.ts` for inspecting and syncing Kilo
//! `kilo.json` / `kilo.jsonc` reasoning flags pointing at the PolyGate gateway.
//! Creates a timestamped backup before atomic replacement; never touches remote hosts.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const NON_REASONING_MARKERS: &[&str] = &[
    "embed",
    "rerank",
    "tts",
    "whisper",
    "speech",
    "audio",
    "moderation",
    "guard",
    "dall-e",
    "imagen",
];

fn should_flag_reasoning(model_id: &str) -> bool {
    let low = model_id.to_ascii_lowercase();
    let trimmed = low.trim();
    if trimmed == "glm-5.3" {
        return false;
    }
    !NON_REASONING_MARKERS.iter().any(|m| trimmed.contains(m))
}

fn ladder_for_model(model_id: &str) -> Option<Value> {
    let low = model_id.to_ascii_lowercase();
    if low.contains("glm-5.4") || low.contains("glm-5.3-flash") {
        Some(json!({
            "low": { "reasoning_effort": "low" },
            "high": { "reasoning_effort": "high" },
            "max": { "reasoning_effort": "max" },
        }))
    } else {
        None
    }
}

pub fn find_kilo_config() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    [
        home.join(".config").join("kilo").join("kilo.jsonc"),
        home.join(".config").join("kilo").join("kilo.json"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Strips `//` and `/* ... */` comments plus trailing commas before `}` or `]`.
pub fn strip_json_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        if in_str {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            if i < chars.len() {
                out.push('\n');
                i += 1;
            }
            continue;
        }
        if ch == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        out.push(ch);
        i += 1;
    }
    // Remove trailing commas before `}` or `]` outside strings.
    let mut cleaned = String::with_capacity(out.len());
    let cc: Vec<char> = out.chars().collect();
    let mut j = 0;
    in_str = false;
    escaped = false;
    while j < cc.len() {
        let ch = cc[j];
        if in_str {
            cleaned.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            cleaned.push(ch);
            j += 1;
            continue;
        }
        if ch == ',' {
            let mut k = j + 1;
            while k < cc.len() && matches!(cc[k], ' ' | '\t' | '\r' | '\n') {
                k += 1;
            }
            if k < cc.len() && matches!(cc[k], '}' | ']') {
                j += 1;
                continue;
            }
        }
        cleaned.push(ch);
        j += 1;
    }
    cleaned
}

fn is_gateway_base_url(raw_url: &str, settings: &Value) -> bool {
    let with_scheme = if raw_url.contains("://") {
        raw_url.to_owned()
    } else {
        format!("http://{raw_url}")
    };
    let Ok(url) = url::Url::parse(&with_scheme) else {
        return false;
    };
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if matches!(host.as_str(), "127.0.0.1" | "localhost" | "0.0.0.0" | "::1")
        || host.starts_with("127.")
    {
        return true;
    }
    if let Some(https) = settings.get("https") {
        for key in ["domain", "ip"] {
            if https
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case(&host))
            {
                return true;
            }
        }
    }
    if let Ok(extra) = std::env::var("POLYGATE_ALLOWED_HOSTS") {
        for name in extra.split(|c: char| c == ',' || c.is_whitespace()) {
            if !name.is_empty() && name.eq_ignore_ascii_case(&host) {
                return true;
            }
        }
    }
    false
}

pub fn inspect_kilo_config(settings: &Value, explicit_path: Option<&Path>) -> Value {
    let target = explicit_path
        .map(Path::to_path_buf)
        .or_else(find_kilo_config);
    let Some(path) = target.filter(|p| p.is_file()) else {
        return json!({
            "found": false,
            "path": "",
            "gatewayProviders": [],
            "modelsTotal": 0,
            "modelsFlagged": 0,
            "modelsMissingFlag": [],
            "needsSync": false,
            "error": "",
        });
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return json!({
                "found": true,
                "path": path.to_string_lossy(),
                "gatewayProviders": [],
                "modelsTotal": 0,
                "modelsFlagged": 0,
                "modelsMissingFlag": [],
                "needsSync": false,
                "error": e.to_string(),
            });
        }
    };
    let data: Value = match serde_json::from_str(&strip_json_comments(&raw)) {
        Ok(v) => v,
        Err(e) => {
            return json!({
                "found": true,
                "path": path.to_string_lossy(),
                "gatewayProviders": [],
                "modelsTotal": 0,
                "modelsFlagged": 0,
                "modelsMissingFlag": [],
                "needsSync": false,
                "error": e.to_string(),
            });
        }
    };
    let mut gateway_providers = Vec::new();
    let mut total = 0usize;
    let mut flagged = 0usize;
    let mut missing = Vec::new();
    if let Some(providers) = data.get("provider").and_then(Value::as_object) {
        for (name, cfg) in providers {
            let base = cfg
                .pointer("/options/baseURL")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !is_gateway_base_url(base, settings) {
                continue;
            }
            gateway_providers.push(name.clone());
            if let Some(models) = cfg.get("models").and_then(Value::as_object) {
                for (model_id, mcfg) in models {
                    if !mcfg.is_object() {
                        continue;
                    }
                    total += 1;
                    if mcfg
                        .get("reasoning")
                        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
                        || mcfg.get("variants").is_some()
                    {
                        flagged += 1;
                    } else if should_flag_reasoning(model_id) {
                        missing.push(model_id.clone());
                    }
                }
            }
        }
    }
    json!({
        "found": true,
        "path": path.to_string_lossy(),
        "gatewayProviders": gateway_providers,
        "modelsTotal": total,
        "modelsFlagged": flagged,
        "modelsMissingFlag": missing,
        "needsSync": !missing.is_empty(),
        "error": "",
    })
}

/// Finds the byte range `(open_brace, close_brace)` of the JSON object for a property key inside `text[start..end]`, skipping comments and strings.
fn find_object_property(text: &str, start: usize, end: usize, key: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    let mut pending_key: Option<String> = None;
    let mut expect_val = false;
    let mut str_start = 0usize;

    while i < end {
        let ch = bytes[i] as char;
        let next = bytes.get(i + 1).map(|b| *b as char);
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
                let s = &text[str_start..i];
                if depth == 1 && !expect_val {
                    pending_key = Some(s.to_owned());
                } else if depth == 1 && expect_val {
                    pending_key = None;
                    expect_val = false;
                }
            }
            i += 1;
            continue;
        }
        if ch == '/' && next == Some('/') {
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && next == Some('*') {
            i += 2;
            while i + 1 < end && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(end);
            continue;
        }
        if ch == '"' {
            in_str = true;
            str_start = i + 1;
            i += 1;
            continue;
        }
        match ch {
            '{' => {
                if depth == 1 && expect_val && pending_key.as_deref() == Some(key) {
                    let close = find_matching_brace(text, i, end)?;
                    return Some((i, close));
                }
                depth += 1;
                if depth == 2 && expect_val {
                    pending_key = None;
                    expect_val = false;
                }
            }
            '}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ':' if depth == 1 && pending_key.is_some() => expect_val = true,
            ',' if depth == 1 => {
                pending_key = None;
                expect_val = false;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_matching_brace(text: &str, open: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = open;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    while i < end {
        let ch = bytes[i] as char;
        let next = bytes.get(i + 1).map(|b| *b as char);
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if ch == '/' && next == Some('/') {
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && next == Some('*') {
            i += 2;
            while i + 1 < end && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(end);
            continue;
        }
        if ch == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn patch_jsonc_model_blocks(raw: &str, providers: &[String], missing: &[String]) -> (String, usize) {
    let mut edits: Vec<(usize, String)> = Vec::new();
    let Some((prov_open, prov_close)) = find_object_property(raw, 0, raw.len(), "provider") else {
        return (raw.to_owned(), 0);
    };
    for pname in providers {
        let Some((p_open, p_close)) = find_object_property(raw, prov_open, prov_close + 1, pname)
        else {
            continue;
        };
        let Some((m_open, m_close)) = find_object_property(raw, p_open, p_close + 1, "models")
        else {
            continue;
        };
        for mid in missing {
            let Some((open, close)) = find_object_property(raw, m_open, m_close + 1, mid) else {
                continue;
            };
            let inner = raw[open + 1..close].trim();
            let has_props = !inner.is_empty();
            let mut snippet = "\"reasoning\": true".to_owned();
            if let Some(ladder) = ladder_for_model(mid) {
                snippet.push_str(", \"variants\": ");
                snippet.push_str(&serde_json::to_string(&ladder).unwrap_or_else(|_| "{}".into()));
            }
            if has_props {
                edits.push((open + 1, format!(" {snippet},")));
            } else {
                edits.push((open + 1, format!(" {snippet} ")));
            }
        }
    }
    if edits.is_empty() {
        return (raw.to_owned(), 0);
    }
    edits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out = raw.to_owned();
    let count = edits.len();
    for (pos, ins) in edits {
        out.insert_str(pos, &ins);
    }
    (out, count)
}

pub fn sync_kilo_reasoning(settings: &Value, explicit_path: Option<&Path>, dry_run: bool) -> Value {
    let status = inspect_kilo_config(settings, explicit_path);
    if status["found"] != true {
        return json!({ "ok": false, "changed": 0, "models": [], "backup": "", "path": "", "error": "Kilo config not found" });
    }
    if status["error"].as_str().is_some_and(|s| !s.is_empty()) {
        return json!({ "ok": false, "changed": 0, "models": [], "backup": "", "path": status["path"], "error": status["error"] });
    }
    let mut missing: Vec<String> = status["modelsMissingFlag"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    missing.sort();
    if missing.is_empty() {
        return json!({ "ok": true, "changed": 0, "models": [], "backup": "", "path": status["path"], "error": "" });
    }
    if dry_run {
        return json!({ "ok": true, "changed": 0, "models": missing, "backup": "", "path": status["path"], "error": "" });
    }
    let path = PathBuf::from(status["path"].as_str().unwrap_or(""));
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return json!({ "ok": false, "changed": 0, "models": [], "backup": "", "path": status["path"], "error": e.to_string() });
        }
    };
    let providers: Vec<String> = status["gatewayProviders"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let (rendered, changed) = patch_jsonc_model_blocks(&raw, &providers, &missing);
    if changed == 0 {
        return json!({ "ok": false, "changed": 0, "models": [], "backup": "", "path": status["path"], "error": "No model blocks matched in config" });
    }
    if serde_json::from_str::<Value>(&strip_json_comments(&rendered)).is_err() {
        return json!({ "ok": false, "changed": 0, "models": [], "backup": "", "path": status["path"], "error": "Patched JSONC failed validation" });
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let backup = PathBuf::from(format!("{}.bak-{stamp}", path.to_string_lossy()));
    let tmp = PathBuf::from(format!("{}.{stamp}.tmp", path.to_string_lossy()));
    if std::fs::copy(&path, &backup).is_err()
        || std::fs::write(&tmp, rendered).is_err()
        || std::fs::rename(&tmp, &path).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
        return json!({ "ok": false, "changed": 0, "models": [], "backup": "", "path": status["path"], "error": "Failed writing Kilo config backup/update" });
    }
    json!({
        "ok": true,
        "changed": changed,
        "models": missing,
        "backup": backup.to_string_lossy(),
        "path": status["path"],
        "error": "",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_and_syncs_kilo_jsonc_with_comments_and_variant_ladders() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("kilo.jsonc");
        std::fs::write(
            &cfg,
            r#"{
  // Local PolyGate
  "provider": {
    "polygate": {
      "options": { "baseURL": "http://127.0.0.1:14317/v1" },
      "models": {
        "glm-5.4": {},
        "text-embed-3": {},
      }
    }
  }
}"#,
        )
        .unwrap();
        let settings = json!({});
        let st = inspect_kilo_config(&settings, Some(&cfg));
        assert_eq!(st["found"], true);
        assert_eq!(st["needsSync"], true);
        assert_eq!(st["modelsMissingFlag"], json!(["glm-5.4"]));

        let dry = sync_kilo_reasoning(&settings, Some(&cfg), true);
        assert_eq!(dry["ok"], true);
        assert_eq!(dry["changed"], 0);

        let res = sync_kilo_reasoning(&settings, Some(&cfg), false);
        assert_eq!(res["ok"], true);
        assert_eq!(res["changed"], 1);
        let raw_after = std::fs::read_to_string(&cfg).unwrap();
        assert!(raw_after.contains("// Local PolyGate"), "JSONC comment must be preserved");
        let updated: Value = serde_json::from_str(&strip_json_comments(&raw_after)).unwrap();
        assert_eq!(
            updated["provider"]["polygate"]["models"]["glm-5.4"]["reasoning"],
            true
        );
        assert!(
            updated["provider"]["polygate"]["models"]["glm-5.4"]["variants"]["high"].is_object()
        );
        assert!(
            updated["provider"]["polygate"]["models"]["text-embed-3"]
                .get("reasoning")
                .is_none()
        );
    }

    #[test]
    fn strip_json_comments_preserves_multibyte_utf8() {
        let input = r#"{
  // Comment with café — 测试 🚀
  "note": "em-dash — café 测试 🚀", /* block */
  "arr": [1, 2,],
}"#;
        let stripped = strip_json_comments(input);
        let parsed: Value = serde_json::from_str(&stripped).unwrap();
        assert_eq!(parsed["note"], "em-dash — café 测试 🚀");
        assert_eq!(parsed["arr"], json!([1, 2]));
    }
}
