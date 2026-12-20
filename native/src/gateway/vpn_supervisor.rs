//! Native Rust subprocess supervisor for external VPN/tunnel helpers
//! (`usque`, `psiphon-tunnel-core`, `wireproxy`).
//! Provides `kill_on_drop` cleanup, bounded log ring buffers, and explicit lifecycle states.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const MAX_LOG_LINES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelperKind {
    Usque,
    Psiphon,
    Wireproxy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelperState {
    Stopped,
    Running,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperStatus {
    pub kind: HelperKind,
    pub state: HelperState,
    pub pid: Option<u32>,
    pub last_error: Option<String>,
    pub logs: Vec<String>,
}

struct Inner {
    state: HelperState,
    pid: Option<u32>,
    last_error: Option<String>,
    logs: VecDeque<String>,
    child: Option<Child>,
}

pub struct VpnSupervisor {
    kind: HelperKind,
    inner: Arc<Mutex<Inner>>,
}

impl Drop for VpnSupervisor {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(mut child) = guard.child.take()
        {
            let _ = child.start_kill();
        }
    }
}

fn push_log(logs: &mut VecDeque<String>, line: String) {
    if logs.len() >= MAX_LOG_LINES {
        logs.pop_front();
    }
    logs.push_back(line.chars().take(500).collect());
}

impl VpnSupervisor {
    pub fn new(kind: HelperKind) -> Self {
        Self {
            kind,
            inner: Arc::new(Mutex::new(Inner {
                state: HelperState::Stopped,
                pid: None,
                last_error: None,
                logs: VecDeque::new(),
                child: None,
            })),
        }
    }

    pub fn status(&self) -> HelperStatus {
        let guard = self.inner.lock().expect("supervisor mutex");
        HelperStatus {
            kind: self.kind,
            state: guard.state,
            pid: guard.pid,
            last_error: guard.last_error.clone(),
            logs: guard.logs.iter().cloned().collect(),
        }
    }

    pub fn start(&self, executable: &PathBuf, args: &[String]) -> Result<u32, String> {
        if !executable.is_file() {
            return Err("Helper executable not found".to_owned());
        }
        self.stop();

        let mut cmd = Command::new(executable);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd.spawn().map_err(|e| {
            if let Ok(mut g) = self.inner.lock() {
                g.state = HelperState::Failed;
                g.last_error = Some(e.to_string());
            }
            e.to_string()
        })?;
        let pid = child.id().unwrap_or(0);

        if let Some(stdout) = child.stdout.take() {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut g) = inner.lock() {
                        push_log(&mut g.logs, line);
                    }
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut g) = inner.lock() {
                        push_log(&mut g.logs, line);
                    }
                }
            });
        }

        if let Ok(mut g) = self.inner.lock() {
            g.state = HelperState::Running;
            g.pid = Some(pid);
            g.last_error = None;
            g.child = Some(child);
        }
        Ok(pid)
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(mut child) = guard.child.take() {
                let _ = child.start_kill();
            }
            guard.state = HelperState::Stopped;
            guard.pid = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manages_missing_executable_and_log_bounds() {
        let sup = VpnSupervisor::new(HelperKind::Wireproxy);
        assert_eq!(sup.status().state, HelperState::Stopped);
        let err = sup
            .start(&PathBuf::from("nonexistent-vpn-helper.exe"), &[])
            .unwrap_err();
        assert!(err.contains("not found"));

        let mut logs = VecDeque::new();
        for i in 0..(MAX_LOG_LINES + 25) {
            push_log(&mut logs, format!("line-{i}"));
        }
        assert_eq!(logs.len(), MAX_LOG_LINES);
        assert_eq!(logs.front().map(String::as_str), Some("line-25"));
    }
}
