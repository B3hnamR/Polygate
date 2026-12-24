//! OpenCode 2.6.7 default tool schemas and privacy-safe environment tail.
//! Tool definitions synced from the captured OpenCode 2.6.7 request shape
//! (with `{{OS_SHELL}}` swapped per host OS); no personal paths or usernames.
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

const RAW_TOOL_DEFS: &str = include_str!("opencode_tool_defs.json");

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
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| d.as_secs() as i64);
    let date = format_utc_date(secs);
    let (workdir, temp_dir, platform) = if cfg!(windows) {
        ("C:\\workspace", "C:\\Temp\\opencode", "win32")
    } else if cfg!(target_os = "macos") {
        ("/workspace", "/tmp/opencode", "darwin")
    } else {
        ("/workspace", "/tmp/opencode", "linux")
    };
    format!(
        "Today's date: {date}\n\n\
Here is some useful information about the environment you are running in:\n\
<env>\n\
  Working directory: {workdir}\n\
  Workspace root folder: {workdir}\n\
  Is directory a git repo: no\n\
  Platform: {platform}\n\
</env>\n\n\
Prefer {temp_dir} over generic system temporary directories such as /tmp; it is pre-created and approved for external access.\n\
When you create a worktree outside the current working directory and intend to use it as your primary working directory, consider using `execute` to call `tools.opencode.session.move` and make the worktree the session's working directory."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_12_tools_with_os_shell_and_env_tail() {
        let tools = default_tools();
        assert_eq!(tools.len(), 12);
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
        assert!(tail.contains("tools.opencode.session.move"));
    }
}
