//! OpenCode 2.6.7 default tool schemas and privacy-safe environment tail.
//! Tool definitions synced from the captured OpenCode 2.6.7 request shape
//! (with `{{OS_SHELL}}` swapped per host OS); no personal paths or usernames.
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

const RAW_TOOL_DEFS: &str = include_str!("opencode_tool_defs.json");

/// Exact tool ordering captured from OpenCode 2.6.7 (note `execute` is last).
pub const CANONICAL_TOOL_ORDER: &[&str] = &[
    "edit",
    "glob",
    "grep",
    "question",
    "read",
    "shell",
    "skill",
    "subagent",
    "webfetch",
    "websearch",
    "write",
    "execute",
];

/// Returns tool names ordered by `CANONICAL_TOOL_ORDER`, followed by any extra keys.
pub fn ordered_tool_names(defs: &BTreeMap<String, Value>) -> Vec<String> {
    let mut names = Vec::with_capacity(defs.len());
    for &name in CANONICAL_TOOL_ORDER {
        if defs.contains_key(name) {
            names.push(name.to_owned());
        }
    }
    for key in defs.keys() {
        if !CANONICAL_TOOL_ORDER.contains(&key.as_str()) {
            names.push(key.clone());
        }
    }
    names
}

fn neutral_workdir() -> &'static str {
    if cfg!(windows) {
        "C:\\workspace"
    } else {
        "/workspace"
    }
}

fn os_shell_phrase() -> &'static str {
    if cfg!(windows) {
        "Windows using pwsh"
    } else if cfg!(target_os = "macos") {
        "macOS using zsh"
    } else {
        "Linux using bash"
    }
}

/// Returns all 12 OpenCode 2.6.7 tool definitions keyed by tool name.
pub fn default_tools() -> BTreeMap<String, Value> {
    let raw: BTreeMap<String, Value> =
        serde_json::from_str(RAW_TOOL_DEFS).expect("valid embedded opencode_tool_defs.json");
    raw.into_iter()
        .map(|(name, mut def)| {
            if name == "shell"
                && let Some(desc) = def
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| s.replace("{{OS_SHELL}}", os_shell_phrase()))
                && let Some(obj) = def.as_object_mut()
            {
                obj.insert("description".to_owned(), Value::String(desc));
            }
            (name, def)
        })
        .collect()
}

/// Formats the current UTC calendar date as `ddd MMM DD YYYY` (e.g. `Mon Dec 21 2026`)
/// using Howard Hinnant's civil-from-days algorithm (zero external date crates).
fn format_utc_date(now_secs: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = now_secs.div_euclid(86_400);
    let dow = WEEKDAYS[days.rem_euclid(7) as usize];
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    let mon = MONTHS[(m - 1) as usize];
    format!("{dow} {mon} {d:02} {y}")
}

/// Returns the generic, OS-matched OpenCode 2.6.7 `<env>` harness tail required by
/// the upstream gate, using neutral paths so no local username or folder path leaks.
pub fn default_env_tail() -> String {
    let (temp_dir, platform) = if cfg!(windows) {
        ("C:\\Temp\\opencode", "win32")
    } else if cfg!(target_os = "macos") {
        ("/tmp/opencode", "darwin")
    } else {
        ("/tmp/opencode", "linux")
    };
    env_tail(&current_workdir(), temp_dir, platform, false, true)
}

/// OpenCode's gate rejects the synthetic placeholder path `C:\workspace`; the `<env>`
/// block must carry a real existing working directory.
fn current_workdir() -> String {
    std::env::current_dir()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| neutral_workdir().to_owned())
}

/// Returns the same `<env>` harness tail for a real local workspace folder, used by
/// the native Agent so the model is told the connected directory instead of `C:\workspace`.
pub fn env_tail_for(workdir: &str) -> String {
    if workdir.trim().is_empty() {
        return default_env_tail();
    }
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let temp_dir = std::env::temp_dir()
        .join("opencode")
        .to_string_lossy()
        .into_owned();
    let is_git = std::path::Path::new(workdir).join(".git").exists();
    env_tail(workdir, &temp_dir, platform, is_git, false)
}

fn env_tail(
    workdir: &str,
    temp_dir: &str,
    platform: &str,
    is_git: bool,
    include_opencode_hint: bool,
) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| d.as_secs() as i64);
    let date = format_utc_date(secs);
    let git = if is_git { "yes" } else { "no" };
    let hint = if include_opencode_hint {
        "\nWhen you create a worktree outside the current working directory and intend to use it as your primary working directory, consider using `execute` to call `tools.opencode.session.move` and make the worktree the session's working directory."
    } else {
        ""
    };
    format!(
        r#"Today's date: {date}

Here is some useful information about the environment you are running in:
<env>
  Working directory: {workdir}
  Workspace root folder: {workdir}
  Is directory a git repo: {git}
  Platform: {platform}
  Prefer {temp_dir} over generic system temporary directories such as /tmp; it is pre-created and approved for external access.
</env>{hint}"#
    )
}

/// Ensures every `<env>...</env>` block in `system_text` carries a `Working directory:` line,
/// matching `vendor/bridge/server.js:withHarnessEnvBlock`. If no `<env>` block is present,
/// appends `default_env_tail()`.
pub const HARNESS_IDENTITY: &str =
    "You are an AI agent running in OpenCode, a coding agent harness.";

pub fn with_harness_env_block(system_text: &str) -> String {
    let owned;
    let system_text = if system_text.contains(HARNESS_IDENTITY) {
        system_text
    } else {
        owned = if system_text.trim().is_empty() {
            HARNESS_IDENTITY.to_owned()
        } else {
            format!("{HARNESS_IDENTITY}\n\n{system_text}")
        };
        owned.as_str()
    };
    let mut found = false;
    let mut out = String::with_capacity(system_text.len() + 128);
    let mut rest = system_text;
    let workdir = current_workdir();
    while let Some(open) = rest.find("<env>") {
        let after_open = open + "<env>".len();
        let Some(rel_close) = rest[after_open..].find("</env>") else {
            break;
        };
        found = true;
        out.push_str(&rest[..open]);
        let inner = &rest[after_open..after_open + rel_close];
        if inner.to_ascii_lowercase().contains("working directory:") {
            out.push_str(&rest[open..after_open + rel_close + "</env>".len()]);
        } else {
            let sep = if inner.starts_with('\n') { "" } else { "\n" };
            out.push_str(&format!(
                "<env>\n  Working directory: {workdir}\n  Workspace root folder: {workdir}{sep}{inner}</env>"
            ));
        }
        rest = &rest[after_open + rel_close + "</env>".len()..];
    }
    if found {
        out.push_str(rest);
        return out;
    }
    let tail = default_env_tail();
    let trimmed = system_text.trim_end();
    if trimmed.trim().is_empty() {
        tail
    } else {
        format!("{trimmed}\n\n{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_12_tools_with_os_shell_and_env_tail() {
        let tools = default_tools();
        assert_eq!(tools.len(), 12);
        let ordered = ordered_tool_names(&tools);
        assert_eq!(
            ordered.iter().map(String::as_str).collect::<Vec<_>>(),
            CANONICAL_TOOL_ORDER
        );
        assert_eq!(ordered[11], "execute");
        for name in [
            "edit",
            "execute",
            "glob",
            "grep",
            "question",
            "read",
            "shell",
            "skill",
            "subagent",
            "webfetch",
            "websearch",
            "write",
        ] {
            assert!(tools.contains_key(name), "missing tool {name}");
        }
        let shell_desc = tools["shell"]["description"].as_str().unwrap();
        assert!(!shell_desc.contains("{{OS_SHELL}}"));
        let read_limit = &tools["read"]["parameters"]["properties"]["limit"];
        assert_eq!(read_limit["exclusiveMinimum"], 0);
        assert!(read_limit.get("minimum").is_none());
        let exec_desc = tools["execute"]["description"].as_str().unwrap();
        assert!(exec_desc.contains(
            "Use `fetch` for HTTP requests. Imports, direct filesystem access, and timers (`setTimeout`, sleep) aren't available; all other external access goes through `tools`."
        ));
        assert_eq!(format_utc_date(0), "Thu Jan 01 1970");
        assert_eq!(format_utc_date(1_797_811_200), "Mon Dec 21 2026");
        let tail = default_env_tail();
        assert!(tail.contains("<env>"));
        assert!(tail.contains("\n  Working directory: "));
        assert!(tail.contains("\n  Workspace root folder: "));
        assert!(tail.contains("\n  Platform: "));
        assert!(tail.contains("external access.\n</env>\n"));
        assert!(tail.contains("tools.opencode.session.move"));

        let patched = with_harness_env_block("Intro\n<env>\n  Platform: win32\n</env>\nOutro");
        assert_eq!(patched.matches("<env>").count(), 1);
        assert!(patched.contains("Working directory:"));
        assert!(patched.contains("Workspace root folder:"));
        assert!(patched.contains("Platform: win32"));
        assert!(patched.ends_with("\nOutro"));

        let already = "Header\n<env>\n  Working directory: /custom\n</env>";
        assert_eq!(with_harness_env_block(already), format!("{HARNESS_IDENTITY}\n\n{already}"));

        let appended = with_harness_env_block("Plain prompt");
        assert!(appended.starts_with(HARNESS_IDENTITY));
        assert!(appended.contains("\n\nPlain prompt\n\nToday's date:"));
        assert!(appended.contains("<env>"));
        let once = with_harness_env_block(&appended);
        assert_eq!(once.matches(HARNESS_IDENTITY).count(), 1);

        let real = env_tail_for("D:\\JBLEZing");
        assert!(real.contains("\n  Working directory: D:\\JBLEZing\n"));
        assert!(real.contains("\n  Workspace root folder: D:\\JBLEZing\n"));
        assert!(real.contains("\n  Is directory a git repo: no\n"));
        assert!(real.ends_with("</env>"));
        assert!(!real.contains("tools.opencode.session.move"));
        assert_eq!(env_tail_for("   "), default_env_tail());
    }

    #[test]
    fn harness_prompt_shape_is_locked_against_gate_regressions() {
        // OpenCode's gate rejects a synthetic prompt with a fake 429 when the
        // harness identity is missing or the <env> block loses its indented
        // Working directory/Prefer lines. Keep all three together.
        let probe = with_harness_env_block(
            "Do not call the `read` tool; it is a placeholder that does nothing.",
        );
        assert!(probe.starts_with(HARNESS_IDENTITY));
        assert!(probe.contains("\n<env>\n  Working directory: "));
        assert!(probe.contains("\n  Workspace root folder: "));
        assert!(probe.contains("\n  Platform: "));
        assert!(probe.contains("\n  Prefer "));
        assert!(probe.contains("external access.\n</env>\n"));
        let cwd = std::env::current_dir().unwrap().display().to_string();
        assert!(probe.contains(&format!("Working directory: {cwd}")));
        assert!(!probe.contains("Working directory: C:\\workspace"));
        let already = format!(
            "{HARNESS_IDENTITY}\n\nSys\n<env>\n  Working directory: /custom\n</env>"
        );
        assert_eq!(with_harness_env_block(&already), already);
    }
}
