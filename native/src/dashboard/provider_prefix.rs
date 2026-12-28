use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

const PREFIX_RESERVED: &[&str] = &[
    "opencode",
    "kilo",
    "zai",
    "deepai",
    "nexamodel",
    "workbuddy",
    "qwenwork",
    "freebuff",
    "free",
    "auto",
    "chain",
];

static PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,29}$").expect("valid regex"));
static NON_ALNUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("valid regex"));

pub(crate) fn check_prefix(typed: &str, name: &str, existing_ids: &[String]) -> Value {
    let clean = typed.trim().to_lowercase();
    if !clean.is_empty() {
        if !PREFIX_RE.is_match(&clean) {
            return json!({
                "ok": false,
                "error": "The model prefix can use lowercase letters, numbers and dashes, up to 30 characters.",
            });
        }
        if PREFIX_RESERVED.contains(&clean.as_str()) || existing_ids.iter().any(|id| id == &clean) {
            return json!({
                "ok": false,
                "error": format!("The prefix \"{clean}\" is already used. Choose another."),
            });
        }
        return json!({ "ok": true, "prefix": clean, "needs_suffix": false });
    }
    let lowered = name.to_lowercase();
    let replaced = NON_ALNUM_RE.replace_all(&lowered, "-");
    let trimmed = replaced.trim_matches('-');
    let base: String = trimmed
        .encode_utf16()
        .take(24)
        .collect::<Vec<_>>()
        .pipe_utf16();
    if !base.is_empty()
        && !PREFIX_RESERVED.contains(&base.as_str())
        && !existing_ids.iter().any(|id| id == &base)
    {
        return json!({ "ok": true, "prefix": base, "needs_suffix": false });
    }
    let fallback = if base.is_empty() {
        "p".to_owned()
    } else {
        base
    };
    json!({ "ok": true, "prefix": fallback, "needs_suffix": true })
}

trait PipeUtf16 {
    fn pipe_utf16(self) -> String;
}

impl PipeUtf16 for Vec<u16> {
    fn pipe_utf16(self) -> String {
        String::from_utf16_lossy(&self)
    }
}
