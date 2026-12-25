//! Native Bun-free Agent turn runner with workspace-trust enforcement,
//! bounded step execution, and atomic `AgentJournal` lifecycle recording.
#![allow(dead_code)]
use super::agent_journal::{AgentJournal, TurnEntry, TurnStatus};
use std::collections::BTreeSet;
use std::sync::Mutex;

const DEFAULT_STEPS: usize = 48;
pub fn max_steps(settings: &serde_json::Value) -> usize {
    settings["agentMaxSteps"]
        .as_u64()
        .filter(|n| (1..=128).contains(n))
        .map_or(DEFAULT_STEPS, |n| n as usize)
}

pub struct AgentPolicy {
    pub max_steps: usize,
    pub allowed_tools: BTreeSet<String>,
    pub denied_tools: BTreeSet<String>,
}

impl Default for AgentPolicy {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_STEPS,
            allowed_tools: BTreeSet::new(),
            denied_tools: BTreeSet::new(),
        }
    }
}

impl AgentPolicy {
    pub fn tool_permitted(&self, name: &str) -> bool {
        if self.denied_tools.contains(name) {
            return false;
        }
        self.allowed_tools.is_empty() || self.allowed_tools.contains(name)
    }
}

pub enum StepOutcome {
    Done(String),
    ToolCall { name: String },
    Failed(String),
}

#[allow(clippy::too_many_arguments)]
pub fn run_turn<F>(
    journal: &Mutex<AgentJournal>,
    policy: &AgentPolicy,
    workspace_root: &str,
    session_id: &str,
    turn_id: &str,
    model: &str,
    now_ms: u64,
    mut step: F,
) -> Result<TurnStatus, &'static str>
where
    F: FnMut(usize) -> StepOutcome,
{
    {
        let j = journal.lock().map_err(|_| "journal_locked")?;
        if !j.is_trusted(workspace_root) {
            return Err("workspace_untrusted");
        }
        j.append_turn(&TurnEntry {
            id: turn_id.to_owned(),
            session_id: session_id.to_owned(),
            status: TurnStatus::Running,
            model: model.to_owned(),
            started_ms: now_ms,
            finished_ms: None,
            summary: "started".to_owned(),
        })
        .map_err(|_| "journal_write_failed")?;
    }

    let mut final_status = TurnStatus::Failed;
    let mut summary = "max steps exceeded".to_owned();

    for idx in 0..policy.max_steps {
        match step(idx) {
            StepOutcome::Done(msg) => {
                final_status = TurnStatus::Completed;
                summary = msg;
                break;
            }
            StepOutcome::ToolCall { name } => {
                if !policy.tool_permitted(&name) {
                    final_status = TurnStatus::Canceled;
                    summary = format!("denied tool: {name}");
                    break;
                }
            }
            StepOutcome::Failed(err) => {
                final_status = TurnStatus::Failed;
                summary = err;
                break;
            }
        }
    }

    let j = journal.lock().map_err(|_| "journal_locked")?;
    j.append_turn(&TurnEntry {
        id: turn_id.to_owned(),
        session_id: session_id.to_owned(),
        status: final_status,
        model: model.to_owned(),
        started_ms: now_ms,
        finished_ms: Some(now_ms),
        summary,
    })
    .map_err(|_| "journal_write_failed")?;
    Ok(final_status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_trust_tool_denylist_and_records_terminal_turn_status() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Mutex::new(AgentJournal::open(dir.path()).unwrap());
        let mut policy = AgentPolicy::default();
        policy.denied_tools.insert("shell_rm".into());

        assert_eq!(
            run_turn(&journal, &policy, "C:\\Repo", "s1", "t0", "m", 1, |_| {
                StepOutcome::Done("ok".into())
            })
            .unwrap_err(),
            "workspace_untrusted"
        );

        journal.lock().unwrap().trust_workspace("C:\\Repo");

        let denied = run_turn(&journal, &policy, "c:\\repo\\", "s1", "t1", "m", 10, |_| {
            StepOutcome::ToolCall {
                name: "shell_rm".into(),
            }
        })
        .unwrap();
        assert_eq!(denied, TurnStatus::Canceled);

        let ok = run_turn(&journal, &policy, "C:\\Repo", "s1", "t2", "m", 20, |i| {
            if i == 0 {
                StepOutcome::ToolCall {
                    name: "read".into(),
                }
            } else {
                StepOutcome::Done("finished".into())
            }
        })
        .unwrap();
        assert_eq!(ok, TurnStatus::Completed);

        let latest = journal.lock().unwrap().latest_by_turn("s1").unwrap();
        assert_eq!(latest.len(), 2);
        assert_eq!(latest[0].status, TurnStatus::Canceled);
        assert_eq!(latest[1].status, TurnStatus::Completed);
    }
}
