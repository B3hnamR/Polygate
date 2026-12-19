//! Pure Z.ai account snapshot detection, splitting, and field extraction.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const MAX_SNAPSHOT_UTF16: usize = 24_576;

static SNAPSHOT_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([a-z][a-z0-9_]*)\s*:\s*(.*)$").expect("valid regex"));
static SNAPSHOT_MARKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^(?:access_token|account_id|zcode_user_id|refresh_token|device_mid)\s*:\s*\S")
        .expect("valid regex")
});
static SNAPSHOT_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^#\s*zcode account snapshot\b").expect("valid regex"));
static SEP_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[-=]{3,}\s*$").expect("valid regex"));

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    LooksLikeSnapshot { text: String },
    SplitSnapshotBlocks { text: String },
    ParseSnapshotFields { text: String },
}

fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

fn is_leading_field(k: &str) -> bool {
    matches!(
        k,
        "account_id" | "zcode_user_id" | "email" | "name" | "device_mid"
    )
}

fn has_content(lines: &[&str]) -> bool {
    lines.iter().any(|l| {
        let t = l.trim();
        !t.is_empty() && !t.starts_with('#')
    })
}

fn split_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut has_token = false;
    let mut token_line: isize = -1;
    let mut possible_start: isize = -1;

    let flush = |blocks: &mut Vec<String>,
                 cur: &mut Vec<&str>,
                 seen_keys: &mut HashSet<String>,
                 has_token: &mut bool,
                 token_line: &mut isize,
                 possible_start: &mut isize| {
        if has_content(cur) {
            blocks.push(cur.join("\n").trim().to_owned());
        }
        cur.clear();
        seen_keys.clear();
        *has_token = false;
        *token_line = -1;
        *possible_start = -1;
    };

    for raw_line in split_lines(text) {
        let trimmed = raw_line.trim();
        if SEP_LINE_RE.is_match(trimmed) {
            flush(
                &mut blocks,
                &mut cur,
                &mut seen_keys,
                &mut has_token,
                &mut token_line,
                &mut possible_start,
            );
            continue;
        }
        if SNAPSHOT_HEADER_RE.is_match(trimmed) {
            if has_content(&cur) {
                flush(
                    &mut blocks,
                    &mut cur,
                    &mut seen_keys,
                    &mut has_token,
                    &mut token_line,
                    &mut possible_start,
                );
            }
            cur.push(raw_line);
            continue;
        }
        if let Some(caps) = SNAPSHOT_LINE_RE.captures(trimmed) {
            let k = caps[1].to_lowercase();
            let token = k == "access_token" || k == "token";
            if k == "captured_at" && !seen_keys.is_empty() {
                flush(
                    &mut blocks,
                    &mut cur,
                    &mut seen_keys,
                    &mut has_token,
                    &mut token_line,
                    &mut possible_start,
                );
            }
            if has_token {
                if possible_start < 0 && (seen_keys.contains(&k) || is_leading_field(&k)) {
                    possible_start = cur.len() as isize;
                }
                if token {
                    let start = if possible_start > token_line {
                        possible_start as usize
                    } else {
                        cur.len()
                    };
                    let leading: Vec<&str> = cur.drain(start..).collect();
                    flush(
                        &mut blocks,
                        &mut cur,
                        &mut seen_keys,
                        &mut has_token,
                        &mut token_line,
                        &mut possible_start,
                    );
                    cur = leading;
                    for line in &cur {
                        if let Some(field) = SNAPSHOT_LINE_RE.captures(line.trim()) {
                            seen_keys.insert(field[1].to_lowercase());
                        }
                    }
                }
            }
            cur.push(raw_line);
            seen_keys.insert(k);
            if token {
                has_token = true;
                token_line = cur.len() as isize - 1;
            }
            continue;
        }
        cur.push(raw_line);
    }
    flush(
        &mut blocks,
        &mut cur,
        &mut seen_keys,
        &mut has_token,
        &mut token_line,
        &mut possible_start,
    );
    blocks
}

fn parse_fields(text: &str) -> Value {
    if text.encode_utf16().count() > MAX_SNAPSHOT_UTF16 {
        return json!({ "ok": false, "error": "That account copy is too large." });
    }
    let mut raw: HashMap<String, String> = HashMap::new();
    for raw_line in split_lines(text) {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(caps) = SNAPSHOT_LINE_RE.captures(line) {
            raw.insert(caps[1].to_lowercase(), caps[2].trim().to_owned());
        }
    }
    let access_token = raw
        .get("access_token")
        .filter(|s| !s.is_empty())
        .or_else(|| raw.get("token").filter(|s| !s.is_empty()))
        .cloned()
        .unwrap_or_default();
    if access_token.is_empty() {
        return json!({ "ok": false, "error": "That account snapshot has no access_token." });
    }
    let mut fields = Map::new();
    fields.insert("access_token".to_owned(), Value::String(access_token));
    let account_id = raw
        .get("account_id")
        .filter(|s| !s.is_empty())
        .or_else(|| raw.get("zcode_user_id").filter(|s| !s.is_empty()));
    if let Some(id) = account_id {
        fields.insert("account_id".to_owned(), Value::String(id.clone()));
    }
    for key in [
        "email",
        "name",
        "device_mid",
        "refresh_token",
        "refresh_cookie",
        "password",
        "client_id",
        "issuer",
    ] {
        if let Some(v) = raw.get(key)
            && !v.is_empty()
        {
            fields.insert(key.to_owned(), Value::String(v.clone()));
        }
    }
    json!({ "ok": true, "fields": fields })
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::LooksLikeSnapshot { text } => {
            let matched = SNAPSHOT_MARKER_RE.is_match(&text) || SNAPSHOT_HEADER_RE.is_match(&text);
            json!({ "matched": matched })
        }
        Request::SplitSnapshotBlocks { text } => {
            json!({ "blocks": split_blocks(&text) })
        }
        Request::ParseSnapshotFields { text } => parse_fields(&text),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_zai_import_policy_v1(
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
    fn detects_splits_and_parses_synthetic_snapshots() {
        let sample = "# ZCode account snapshot\nemail: a@example.test\naccess_token: tok1\n---\nemail: b@example.test\ntoken: tok2\n";
        assert_eq!(
            eval(json!({"op":"looks_like_snapshot","text":sample}))["matched"],
            true
        );
        let blocks = eval(json!({"op":"split_snapshot_blocks","text":sample}))["blocks"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(blocks.len(), 2);
        let parsed = eval(json!({"op":"parse_snapshot_fields","text":blocks[1]}));
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["fields"]["access_token"], "tok2");
        assert_eq!(parsed["fields"]["email"], "b@example.test");
    }
}
