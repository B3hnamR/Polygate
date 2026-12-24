//! Sandboxed interactive session terminal ported from `backend/agent-terminal.ts`.
//! Backs `GET /admin/agent/session/terminal` and `POST /admin/agent/session/terminal/{run,stop,clear}`.
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::Command;

const MAX_OUTPUT_CHARS: usize = 200_000;
const MAX_RUNNING: usize = 4;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Default)]
struct TerminalInner {
    folder: String,
    command: String,
    output: String,
    running: bool,
    started: u64,
    ended: Option<u64>,
    exit_code: Option<i32>,
    truncated: bool,
    pid: Option<u32>,
}

impl TerminalInner {
    fn append(&mut self, chunk: &str) {
        self.output.push_str(chunk);
        if self.output.len() > MAX_OUTPUT_CHARS {
            let cut = self.output.len() - MAX_OUTPUT_CHARS;
            let start = self.output.ceil_char_boundary(cut);
            self.output = self.output[start..].to_owned();
            self.truncated = true;
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "folder": self.folder,
            "command": self.command,
            "output": self.output,
            "running": self.running,
            "started": self.started,
            "ended": self.ended,
            "exitCode": self.exit_code,
            "truncated": self.truncated,
        })
    }
}

fn registry() -> &'static Mutex<HashMap<String, Arc<Mutex<TerminalInner>>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<Mutex<TerminalInner>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_sensitive_env(key: &str) -> bool {
    let up = key.to_ascii_uppercase();
    up.starts_with("POLYGATE_")
        || up.starts_with("OPENCODE_")
        || up.contains("TOKEN")
        || up.contains("PASSWORD")
        || up.contains("SECRET")
        || up.contains("API_KEY")
}

pub fn state_json(session_id: &str) -> Value {
    let term = registry()
        .lock()
        .ok()
        .and_then(|m| m.get(session_id).cloned())
        .and_then(|arc| arc.lock().ok().map(|t| t.to_json()));
    json!({ "terminal": term })
}

pub fn run_command(session_id: &str, folder: &str, command: &str) -> Result<Value, String> {
    let cmd_trimmed = command.trim();
    if cmd_trimmed.is_empty() || command.len() > 20_000 || command.contains('\0') {
        return Err("Enter a command of up to 20,000 characters.".to_owned());
    }
    let running_count = registry().lock().ok().map_or(0, |m| {
        m.values()
            .filter(|a| a.lock().ok().is_some_and(|t| t.running))
            .count()
    });
    if running_count >= MAX_RUNNING {
        return Err("Four terminal commands are already running. Stop one first.".to_owned());
    }
    if let Ok(m) = registry().lock()
        && let Some(existing) = m.get(session_id)
        && existing.lock().ok().is_some_and(|t| t.running)
    {
        return Err("This session already has a running terminal command.".to_owned());
    }

    let term = Arc::new(Mutex::new(TerminalInner {
        folder: folder.to_owned(),
        command: command.to_owned(),
        running: true,
        started: now_ms(),
        ..Default::default()
    }));
    if let Ok(mut m) = registry().lock() {
        m.insert(session_id.to_owned(), Arc::clone(&term));
    }

    let mut proc_cmd = if cfg!(windows) {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", command]);
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", command]);
        c
    };
    proc_cmd
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    for (k, v) in std::env::vars() {
        if !is_sensitive_env(&k) {
            proc_cmd.env(k, v);
        }
    }

    let mut child = match proc_cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            if let Ok(mut t) = term.lock() {
                t.append(&format!("\nCould not start command: {e}"));
                t.running = false;
                t.ended = Some(now_ms());
            }
            return Err(format!("Could not start command: {e}"));
        }
    };
    if let Ok(mut t) = term.lock() {
        t.pid = child.id();
    }
    let snapshot = term.lock().ok().map(|t| t.to_json()).unwrap_or(Value::Null);

    if let Some(stdout) = child.stdout.take() {
        let t_out = Arc::clone(&term);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let s = String::from_utf8_lossy(&buf[..n]);
                if let Ok(mut t) = t_out.lock() {
                    t.append(&s);
                }
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let t_err = Arc::clone(&term);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let s = String::from_utf8_lossy(&buf[..n]);
                if let Ok(mut t) = t_err.lock() {
                    t.append(&s);
                }
            }
        });
    }
    let t_wait = Arc::clone(&term);
    tokio::spawn(async move {
        let code = child.wait().await.ok().and_then(|s| s.code());
        if let Ok(mut t) = t_wait.lock() {
            t.running = false;
            t.exit_code = code;
            t.ended = Some(now_ms());
            t.pid = None;
        }
    });
    Ok(json!({ "terminal": snapshot }))
}

pub fn stop_command(session_id: &str) -> Value {
    let pid = registry()
        .lock()
        .ok()
        .and_then(|m| m.get(session_id).cloned())
        .and_then(|a| a.lock().ok().and_then(|t| if t.running { t.pid } else { None }));
    if let Some(p) = pid {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &p.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = std::process::Command::new("kill")
                .args(["-9", &p.to_string()])
                .status();
        }
    }
    state_json(session_id)
}

pub fn clear_terminal(session_id: &str) -> Result<Value, String> {
    if let Ok(mut m) = registry().lock() {
        if let Some(existing) = m.get(session_id)
            && existing.lock().ok().is_some_and(|t| t.running)
        {
            return Err("Stop the terminal command before clearing its output.".to_owned());
        }
        m.remove(session_id);
    }
    Ok(json!({ "ok": true, "terminal": Value::Null }))
}

/// Hardened read-only Git inspector (`git --no-optional-locks -c core.fsmonitor=false -C <folder>`).
pub fn inspect_git(
    state: &super::native_server::StandaloneState,
    val: &Value,
) -> (axum::http::StatusCode, Value) {
    use axum::http::StatusCode;
    if val.get("confirm").and_then(Value::as_bool) != Some(true) {
        return (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Confirm Git inspection first before running read-only git commands." }),
        );
    }
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let Some(folder) = s
        .pointer("/agent/sessions")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|x| x.get("id").and_then(Value::as_str) == Some(id)))
        .and_then(|x| x.get("folder").and_then(Value::as_str).map(str::to_owned))
        .filter(|f| !f.is_empty())
    else {
        return (StatusCode::OK, json!({ "repo": false, "files": [] }));
    };
    let trusted = state
        .agent
        .lock()
        .map(|j| j.is_trusted(&folder))
        .unwrap_or(false);
    if !trusted {
        return (
            StatusCode::FORBIDDEN,
            json!({ "error": "Working folder is not trusted." }),
        );
    }
    if let Some(f) = val.get("file").and_then(Value::as_str) {
        if f.is_empty()
            || f.starts_with('-')
            || f.contains('\0')
            || std::path::Path::new(f).is_absolute()
            || std::path::Path::new(f)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return (StatusCode::BAD_REQUEST, json!({ "error": "invalid_file_path" }));
        }
        let out = std::process::Command::new("git")
            .args([
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "-C",
                &folder,
                "diff",
                "--",
                f,
            ])
            .output();
        return match out {
            Ok(o) => (
                StatusCode::OK,
                json!({
                    "file": f,
                    "patch": String::from_utf8_lossy(&o.stdout).into_owned(),
                }),
            ),
            Err(e) => (
                StatusCode::OK,
                json!({ "file": f, "patch": "", "error": e.to_string() }),
            ),
        };
    }
    let status_out = std::process::Command::new("git")
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-C",
            &folder,
            "status",
            "--porcelain",
        ])
        .output();
    match status_out {
        Ok(o) if o.status.success() => {
            let files: Vec<Value> = String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| l.len() >= 4)
                .map(|l| {
                    json!({
                        "status": l[..2].trim().to_owned(),
                        "path": l[3..].trim().to_owned(),
                    })
                })
                .collect();
            (StatusCode::OK, json!({ "repo": true, "files": files }))
        }
        _ => (StatusCode::OK, json!({ "repo": false, "files": [] })),
    }
}

pub fn handle_run_post(
    state: &super::native_server::StandaloneState,
    val: &Value,
) -> (axum::http::StatusCode, Value) {
    use axum::http::StatusCode;
    let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
    let cmd = val.get("command").and_then(Value::as_str).unwrap_or("");
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let folder = s
        .pointer("/agent/sessions")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|x| x.get("id").and_then(Value::as_str) == Some(sid)))
        .and_then(|x| x.get("folder").and_then(Value::as_str).map(str::to_owned))
        .filter(|f| !f.is_empty())
        .or_else(|| val.get("folder").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    if folder.is_empty() || !state.agent.lock().ok().is_some_and(|j| j.is_trusted(&folder)) {
        return (
            StatusCode::FORBIDDEN,
            json!({ "error": "Working folder is not trusted." }),
        );
    }
    match run_command(sid, &folder, cmd) {
        Ok(doc) => (StatusCode::OK, doc),
        Err(e) => (StatusCode::BAD_REQUEST, json!({ "error": e })),
    }
}
