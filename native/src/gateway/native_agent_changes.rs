//! Per-session file change snapshots and safe sandboxed undo store
//! persisted under `state/agent/changes/<session_id>.json`.
use super::native_agent_events;
use super::native_agent_tools;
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
    #[serde(default)]
    pub root: PathBuf,
    #[serde(default)]
    pub after: Option<String>,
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

// Legacy workspace-only snapshots are plain JSON arrays. Only authenticated
// records may authorize an absolute target during undo.
fn load_snapshots(dir: &Path, sid: &str) -> Result<Vec<FileChangeSnapshot>, String> {
    let raw = match fs::read(changes_file(dir, sid)) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let invalid = "Cannot verify Agent backups. Existing snapshots were kept.";
    if let Some(data) = raw.strip_prefix(b"PGUNDO1\n") {
        let plain = crate::storage::open_undo(dir, sid, data.to_vec()).map_err(|_| invalid)?;
        return serde_json::from_slice(&plain).map_err(|_| invalid.into());
    }
    let list: Vec<FileChangeSnapshot> = serde_json::from_slice(&raw).map_err(|_| invalid)?;
    if list.iter().any(|s| Path::new(&s.path).is_absolute()) {
        return Err(invalid.into());
    }
    Ok(list)
}

static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn save_snapshots(dir: &Path, sid: &str, list: &[FileChangeSnapshot]) -> Result<(), String> {
    let path = changes_file(dir, sid);
    let parent = path.parent().ok_or("Missing snapshot directory")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    if list.iter().any(|s| Path::new(&s.path).is_absolute()) {
        use std::io::Write;
        let plain = serde_json::to_vec(list).map_err(|e| e.to_string())?;
        let sealed = crate::storage::seal_undo(dir, sid, &plain).map_err(|e| e.to_string())?;
        tmp.write_all(b"PGUNDO1\n")
            .and_then(|_| tmp.write_all(&sealed))
            .map_err(|e| e.to_string())?;
    } else {
        serde_json::to_writer(&mut tmp, list).map_err(|e| e.to_string())?;
    }
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
fn current(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn file_row(s: &FileChangeSnapshot) -> Value {
    let old = s.before_content.as_deref().unwrap_or_default();
    let new = s.after.as_deref().unwrap_or_default();
    let patch = old
        .lines()
        .map(|l| format!("-{l}"))
        .chain(new.lines().map(|l| format!("+{l}")))
        .collect::<Vec<_>>()
        .join("\n");
    json!({"file":s.path,"status":if s.existed{"modified"}else{"added"},"additions":new.lines().count(),"deletions":old.lines().count(),"patch":patch})
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn apply_write(
    dir: &Path,
    sid: &str,
    turn: &str,
    root: &Path,
    rel: &str,
    tool: &str,
    args: &Value,
    backup: bool,
) -> Result<Value, String> {
    apply_write_with_access(
        dir,
        sid,
        turn,
        root,
        rel,
        tool,
        args,
        backup,
        false,
        Some(dir),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn apply_write_with_access(
    dir: &Path,
    sid: &str,
    turn: &str,
    root: &Path,
    rel: &str,
    tool: &str,
    args: &Value,
    backup: bool,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<Value, String> {
    let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let (path, is_external) =
        native_agent_tools::resolve_path(&root, rel, allow_external, state_dir)?;
    let before = current(&path)?;
    let replacement;
    let content = if tool == "edit_file" {
        let original = before.as_deref().ok_or("Edit requires an existing file")?;
        let old = args["oldText"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Missing oldText")?;
        let new = args["newText"].as_str().ok_or("Missing newText")?;
        if original.find(old).is_none() || original.find(old) != original.rfind(old) {
            return Err("oldText must match exactly once. Include more context.".into());
        }
        replacement = original.replacen(old, new, 1);
        &replacement
    } else {
        args["content"].as_str().ok_or("Missing file content")?
    };
    if !backup {
        if current(&path)? != before {
            return Err("File changed before write".into());
        }
        return native_agent_tools::write_file_with_access(
            &root,
            rel,
            content,
            allow_external,
            state_dir,
        )
        .map_err(str::to_owned);
    }
    // A single workspace-relative identity for absolute, relative and aliased edits.
    let rel = if is_external {
        path.as_path()
    } else {
        path.strip_prefix(&root).map_err(|_| "escape_denied")?
    }
    .to_str()
    .ok_or("invalid_path")?;
    let mut list = load_snapshots(dir, sid)?;
    let original = list.clone();
    if let Some(s) = list.iter_mut().find(|s| s.turn_id == turn && s.path == rel) {
        if s.root != root || s.after != before {
            return Err("File changed outside this turn".into());
        }
        s.after = Some(content.into());
    } else {
        list.push(FileChangeSnapshot {
            turn_id: turn.into(),
            path: rel.into(),
            existed: before.is_some(),
            before_content: before.clone(),
            root: root.clone(),
            after: Some(content.into()),
            ts_ms: now_ms(),
        });
    }
    save_snapshots(dir, sid, &list)?;
    let result = if current(&path)? != before {
        Err("File changed before write")
    } else {
        native_agent_tools::write_file_at(&path, rel, content)
    };
    if result.is_err() {
        save_snapshots(dir, sid, &original)?;
    }
    let result = result?;
    let files: Vec<_> = list
        .iter()
        .filter(|s| s.turn_id == turn)
        .map(file_row)
        .collect();
    native_agent_events::publish(
        dir,
        sid,
        "agent.changes",
        json!({"sessionID":sid,"turn":{"message":turn,"id":turn,"files":files}}),
    );
    Ok(result)
}

pub fn list_changes(state_dir: &Path, session_id: &str) -> Value {
    let list = match load_snapshots(state_dir, session_id) {
        Ok(list) => list,
        Err(error) => return json!({"changes":[],"turns":[],"error":error}),
    };
    let mut turn_ids: Vec<String> = Vec::new();
    for s in &list {
        if !turn_ids.contains(&s.turn_id) {
            turn_ids.push(s.turn_id.clone());
        }
    }
    let turns: Vec<Value> = turn_ids
        .into_iter()
        .map(|tid| {
            let files: Vec<Value> = list
                .iter()
                .filter(|s| s.turn_id == tid)
                .map(file_row)
                .collect();
            json!({ "id": tid,"message":tid, "files": files })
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

pub fn undo_session(
    dir: &Path,
    sid: &str,
    root: Option<&Path>,
    message: &str,
) -> Result<Value, String> {
    let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    if super::native_agent_turn::is_busy(sid) {
        return Err("Wait for the current turn to finish.".into());
    }
    let root = fs::canonicalize(root.ok_or("No trusted folder")?).map_err(|e| e.to_string())?;
    let mut list = load_snapshots(dir, sid)?;
    let turn = list
        .last()
        .ok_or("No undo snapshot available")?
        .turn_id
        .clone();
    if !message.is_empty() && turn != message {
        return Err("Only the most recent turn can be undone safely.".into());
    }
    let mut todo = Vec::new();
    for s in list.iter().rev().filter(|s| s.turn_id == turn) {
        if s.root != root || s.after.is_none() || s.existed != s.before_content.is_some() {
            return Err("Snapshot cannot be verified for this folder.".into());
        }
        let external = Path::new(&s.path).is_absolute();
        let (path, outside) =
            native_agent_tools::resolve_path(&root, &s.path, external, Some(dir))?;
        if outside != external || root.join(&s.path) != path {
            return Err("Snapshot target changed.".into());
        }
        let now = current(&path)?;
        if now != s.after && now != s.before_content {
            return Err(format!(
                "{} changed after the Agent wrote it. Your edits were kept.",
                s.path
            ));
        }
        todo.push((s, path));
    }
    let mut files = Vec::new();
    for (s, path) in todo {
        if native_agent_tools::resolve_path(
            &root,
            &s.path,
            Path::new(&s.path).is_absolute(),
            Some(dir),
        )?
        .0 != path
        {
            return Err("Snapshot target changed during undo.".into());
        }
        let now = current(&path)?;
        if now != s.before_content {
            if now != s.after {
                return Err(format!("{} changed during undo.", s.path));
            }
            if let Some(text) = &s.before_content {
                native_agent_tools::write_file_at(&path, &s.path, text)?;
            } else {
                fs::remove_file(path).map_err(|e| e.to_string())?;
            }
        }
        files.push(s.path.clone());
    }
    list.retain(|s| s.turn_id != turn);
    save_snapshots(dir, sid, &list)?;
    native_agent_events::publish(
        dir,
        sid,
        "agent.undone",
        json!({"sessionID":sid,"message":turn,"files":files}),
    );
    Ok(json!({"ok":true,"session":sid,"reverted":true,"files":files}))
}

#[test]
fn undo_preflights_every_file_and_preserves_retry() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let state = tempfile::tempdir().unwrap();
    let file = p.join("draft");
    fs::write(&file, "before").unwrap();
    for path in ["draft", "created"] {
        apply_write(
            state.path(),
            "s",
            "turn",
            p,
            path,
            "write_file",
            &json!({"content":"agent"}),
            true,
        )
        .unwrap();
    }
    let undo = || undo_session(state.path(), "s", Some(p), "turn");
    fs::write(&file, "later edit").unwrap();
    assert!(undo().is_err());
    assert!(p.join("created").exists());
    assert_eq!(fs::read_to_string(&file).unwrap(), "later edit");
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(undo().is_err());
    fs::remove_dir(&file).unwrap();
    fs::write(&file, "agent").unwrap();
    assert!(undo_session(state.path(), "s", Some(p), "other").is_err());
    assert_eq!(undo().unwrap()["files"].as_array().unwrap().len(), 2);
    assert_eq!(fs::read_to_string(file).unwrap(), "before");
    assert!(!p.join("created").exists());
}

#[test]
fn edits_require_unique_text_and_are_undoable() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let state = tempfile::tempdir().unwrap();
    let file = p.join("draft");
    fs::write(&file, "aaa\r\nlast").unwrap();
    let edit = |old: &str| {
        apply_write(
            state.path(),
            "s",
            "turn",
            p,
            "draft",
            "edit_file",
            &json!({"oldText":old,"newText":"done"}),
            true,
        )
    };
    for old in ["", "aa", "missing"] {
        assert!(edit(old).is_err());
    }
    edit("last").unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "aaa\r\ndone");
    undo_session(state.path(), "s", Some(p), "turn").unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "aaa\r\nlast");
}

#[test]
fn absolute_and_relative_edits_share_one_undo_record() {
    let state = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let target = ws.path().join("draft");
    fs::write(&target, "original").unwrap();
    for (name, value) in [(target.to_str().unwrap(), "first"), ("draft", "second")] {
        apply_write(
            state.path(),
            "s",
            "turn",
            ws.path(),
            name,
            "write",
            &json!({"content":value}),
            true,
        )
        .unwrap();
    }
    let snapshots = load_snapshots(state.path(), "s").unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].path, "draft");
    undo_session(state.path(), "s", Some(ws.path()), "turn").unwrap();
    assert_eq!(fs::read_to_string(target).unwrap(), "original");
}

#[test]
fn external_undo_authenticates_targets_and_preflights_the_whole_turn() {
    let dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let ext = tempfile::tempdir().unwrap();
    let state = dir.path();
    let file = ext.path().join("draft");
    fs::write(&file, "private original").unwrap();
    let write = || {
        apply_write_with_access(
            state,
            "s",
            "turn",
            ws.path(),
            file.to_str().unwrap(),
            "write",
            &json!({"content":"new"}),
            true,
            true,
            Some(state),
        )
    };
    assert!(write().is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "private original");
    fs::write(state.join("vault.key"), [21u8; 32]).unwrap();
    write().unwrap();
    apply_write(
        state,
        "s",
        "turn",
        ws.path(),
        "inside",
        "write",
        &json!({"content":"test"}),
        true,
    )
    .unwrap();
    let store = changes_file(state, "s");
    let bytes = fs::read(&store).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("private original"));
    let plain = serde_json::to_vec(&load_snapshots(state, "s").unwrap()).unwrap();
    let undo = || undo_session(state, "s", Some(ws.path()), "turn");
    fs::write(&store, plain).unwrap();
    assert!(undo().is_err());
    let mut broken = bytes.clone();
    *broken.last_mut().unwrap() ^= 1;
    fs::write(&store, broken).unwrap();
    assert!(undo().is_err());
    assert!(write().is_err());
    fs::write(&store, bytes).unwrap();
    fs::write(&file, "later edit").unwrap();
    assert!(undo().is_err());
    assert!(ws.path().join("inside").exists());
    fs::write(&file, "new").unwrap();
    undo().unwrap();
    assert!(!ws.path().join("inside").exists());
    assert_eq!(fs::read_to_string(file).unwrap(), "private original");
}
