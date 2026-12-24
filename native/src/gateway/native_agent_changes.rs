//! Per-session file change snapshots and safe sandboxed undo store
//! persisted under `state/agent/changes/<session_id>.json`.
use super::native_agent_events;
use super::native_agent_tools::resolve_sandboxed;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeSnapshot {
    pub turn_id: String,
    pub path: String,
    pub existed: bool,
    pub before_content: Option<String>,
    pub ts_ms: u64,
}

fn changes_file(state_dir: &Path, session_id: &str) -> PathBuf {
    let safe: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(80)
        .collect();
    let name = if safe.is_empty() { "default" } else { &safe };
    state_dir
        .join("agent")
        .join("changes")
        .join(format!("{name}.json"))
}

fn load_snapshots(state_dir: &Path, session_id: &str) -> Vec<FileChangeSnapshot> {
    let path = changes_file(state_dir, session_id);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_snapshots(state_dir: &Path, session_id: &str, list: &[FileChangeSnapshot]) {
    let path = changes_file(state_dir, session_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(list) {
        let _ = fs::write(path, bytes);
    }
}

/// Captures the pre-write state of `rel_path` inside `workspace_root` (once per `(turn_id, path)`).
pub fn snapshot_before_write(
    state_dir: &Path,
    session_id: &str,
    turn_id: &str,
    workspace_root: &Path,
    rel_path: &str,
) {
    let Ok(full) = resolve_sandboxed(workspace_root, rel_path) else {
        return;
    };
    let mut list = load_snapshots(state_dir, session_id);
    if list
        .iter()
        .any(|s| s.turn_id == turn_id && s.path == rel_path)
    {
        return;
    }
    let (existed, before_content) = if full.is_file() {
        (true, fs::read_to_string(&full).ok())
    } else {
        (false, None)
    };
    list.push(FileChangeSnapshot {
        turn_id: turn_id.to_owned(),
        path: rel_path.to_owned(),
        existed,
        before_content,
        ts_ms: now_ms(),
    });
    if list.len() > 200 {
        let drop_n = list.len() - 200;
        list.drain(0..drop_n);
    }
    save_snapshots(state_dir, session_id, &list);
    native_agent_events::publish(
        state_dir,
        session_id,
        "agent.changes",
        json!({
            "sessionID": session_id,
            "turn": { "id": turn_id, "files": [rel_path] },
        }),
    );
}

pub fn list_changes(state_dir: &Path, session_id: &str) -> Value {
    let list = load_snapshots(state_dir, session_id);
    let mut turn_ids: Vec<String> = Vec::new();
    for s in &list {
        if !turn_ids.contains(&s.turn_id) {
            turn_ids.push(s.turn_id.clone());
        }
    }
    let turns: Vec<Value> = turn_ids
        .into_iter()
        .map(|tid| {
            let files: Vec<String> = list
                .iter()
                .filter(|s| s.turn_id == tid)
                .map(|s| s.path.clone())
                .collect();
            json!({ "id": tid, "files": files })
        })
        .collect();
    let changes: Vec<Value> = list
        .iter()
        .map(|s| {
            json!({
                "turnId": s.turn_id,
                "path": s.path,
                "existed": s.existed,
                "ts": s.ts_ms,
            })
        })
        .collect();
    json!({ "changes": changes, "turns": turns })
}

/// Restores the most recent turn's snapshotted files inside `workspace_root`.
pub fn undo_session(state_dir: &Path, session_id: &str, workspace_root: Option<&Path>) -> Value {
    let mut list = load_snapshots(state_dir, session_id);
    let Some(last_turn) = list.last().map(|s| s.turn_id.clone()) else {
        return json!({
            "ok": false,
            "session": session_id,
            "reverted": false,
            "files": [],
            "error": "No undo snapshot available for this session",
        });
    };
    let Some(root) = workspace_root else {
        return json!({
            "ok": false,
            "session": session_id,
            "reverted": false,
            "files": [],
            "error": "No trusted workspace folder available for undo",
        });
    };
    let to_revert: Vec<FileChangeSnapshot> = list
        .iter()
        .filter(|s| s.turn_id == last_turn)
        .cloned()
        .collect();
    let mut reverted_files = Vec::new();
    for snap in to_revert.into_iter().rev() {
        let Ok(full) = resolve_sandboxed(root, &snap.path) else {
            continue;
        };
        if snap.existed {
            if let Some(content) = snap.before_content {
                if let Some(parent) = full.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::write(&full, content).is_ok() {
                    reverted_files.push(snap.path);
                }
            }
        } else if full.is_file() && fs::remove_file(&full).is_ok() {
            reverted_files.push(snap.path);
        }
    }
    list.retain(|s| s.turn_id != last_turn);
    save_snapshots(state_dir, session_id, &list);
    native_agent_events::publish(
        state_dir,
        session_id,
        "agent.undone",
        json!({
            "sessionID": session_id,
            "message": format!("Reverted {} file(s).", reverted_files.len()),
            "files": reverted_files,
        }),
    );
    json!({
        "ok": true,
        "session": session_id,
        "reverted": true,
        "files": reverted_files,
    })
}
