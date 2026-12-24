//! Sandboxed native Rust Agent tool executor confined strictly to a trusted workspace root.
//! Rejects path traversal (`..`), absolute paths outside the root, and oversized outputs.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const MAX_READ_BYTES: u64 = 512 * 1024;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist"];

/// Resolves `rel` strictly inside `workspace_root`, rejecting `..` or escaping roots.
pub fn resolve_sandboxed(workspace_root: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    let root = fs::canonicalize(workspace_root).map_err(|_| "invalid_workspace")?;
    let candidate = Path::new(rel);
    if candidate.is_absolute() {
        return Err("absolute_path_denied");
    }
    for comp in candidate.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::Prefix(_) | Component::RootDir
        ) {
            return Err("path_traversal_denied");
        }
    }
    let joined = root.join(candidate);
    if joined.exists() {
        let canon = fs::canonicalize(&joined).map_err(|_| "invalid_path")?;
        if !canon.starts_with(&root) {
            return Err("escape_denied");
        }
        return Ok(canon);
    }
    // For new files, verify the deepest existing ancestor stays inside `root`.
    let mut parent = joined.parent();
    while let Some(p) = parent {
        if p.exists() {
            let canon = fs::canonicalize(p).map_err(|_| "invalid_path")?;
            if !canon.starts_with(&root) {
                return Err("escape_denied");
            }
            break;
        }
        parent = p.parent();
    }
    Ok(joined)
}

pub fn read_file_tool(
    workspace_root: &Path,
    rel: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<Value, &'static str> {
    let path = resolve_sandboxed(workspace_root, rel)?;
    let meta = fs::metadata(&path).map_err(|_| "not_found")?;
    if !meta.is_file() {
        return Err("not_a_file");
    }
    if meta.len() > MAX_READ_BYTES {
        return Err("file_too_large");
    }
    let text = fs::read_to_string(&path).map_err(|_| "read_failed")?;
    let start = offset.unwrap_or(1).saturating_sub(1);
    let take = limit.unwrap_or(2000).min(2000);
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .skip(start)
        .take(take)
        .map(|(i, line)| format!("{}: {line}", i + 1))
        .collect();
    Ok(json!({ "path": rel, "lines": lines.len(), "content": lines.join("\n") }))
}

pub fn write_file_tool(
    workspace_root: &Path,
    rel: &str,
    content: &str,
) -> Result<Value, &'static str> {
    let path = resolve_sandboxed(workspace_root, rel)?;
    let parent = path.parent().ok_or("invalid_path")?;
    fs::create_dir_all(parent).map_err(|_| "mkdir_failed")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "write_failed")?;
    tmp.write_all(content.as_bytes())
        .map_err(|_| "write_failed")?;
    tmp.as_file().sync_all().map_err(|_| "write_failed")?;
    tmp.persist(&path).map_err(|_| "write_failed")?;
    Ok(json!({ "path": rel, "bytes": content.len() }))
}

pub fn list_dir_tool(workspace_root: &Path, rel: &str) -> Result<Value, &'static str> {
    let dir = resolve_sandboxed(workspace_root, rel)?;
    let mut entries = Vec::new();
    for item in fs::read_dir(&dir).map_err(|_| "read_dir_failed")? {
        let Ok(entry) = item else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        entries.push(json!({ "name": name, "dir": is_dir }));
        if entries.len() >= 500 {
            break;
        }
    }
    Ok(json!({ "path": rel, "entries": entries }))
}

pub fn search_text_tool(
    workspace_root: &Path,
    needle: &str,
    max_hits: usize,
) -> Result<Value, &'static str> {
    search_text_in_tool(workspace_root, ".", needle, max_hits)
}

pub fn search_text_in_tool(
    workspace_root: &Path,
    subpath: &str,
    needle: &str,
    max_hits: usize,
) -> Result<Value, &'static str> {
    if needle.is_empty() {
        return Err("empty_query");
    }
    let root = fs::canonicalize(workspace_root).map_err(|_| "invalid_workspace")?;
    let start_dir = if subpath.trim().is_empty() || subpath.trim() == "." {
        root.clone()
    } else {
        resolve_sandboxed(workspace_root, subpath)?
    };
    let mut stack = vec![start_dir];
    let mut hits = Vec::new();
    let cap = max_hits.clamp(1, 200);
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(canon) = fs::canonicalize(&path) else {
                continue;
            };
            if !canon.starts_with(&root) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if canon.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(canon);
                }
                continue;
            }
            if entry.metadata().is_ok_and(|m| m.len() <= MAX_READ_BYTES)
                && let Ok(text) = fs::read_to_string(&canon)
            {
                let rel = canon
                    .strip_prefix(&root)
                    .unwrap_or(&canon)
                    .to_string_lossy()
                    .replace('\\', "/");
                for (i, line) in text.lines().enumerate() {
                    if line.contains(needle) {
                        hits.push(json!({
                            "path": rel,
                            "line": i + 1,
                            "text": line.chars().take(240).collect::<String>(),
                        }));
                        if hits.len() >= cap {
                            return Ok(json!({ "hits": hits }));
                        }
                    }
                }
            }
        }
    }
    Ok(json!({ "hits": hits }))
}

pub async fn run_command_tool(
    workspace_root: &Path,
    program: &str,
    args: &[String],
    timeout_ms: u64,
) -> Result<Value, &'static str> {
    let cwd = fs::canonicalize(workspace_root).map_err(|_| "invalid_workspace")?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let dur = Duration::from_millis(timeout_ms.clamp(100, 120_000));
    let out = tokio::time::timeout(dur, cmd.output())
        .await
        .map_err(|_| "timeout")?
        .map_err(|_| "spawn_failed")?;
    let stdout = String::from_utf8_lossy(&out.stdout[..out.stdout.len().min(MAX_OUTPUT_BYTES)]);
    let stderr = String::from_utf8_lossy(&out.stderr[..out.stderr.len().min(MAX_OUTPUT_BYTES)]);
    Ok(json!({
        "exitCode": out.status.code().unwrap_or(-1),
        "stdout": stdout,
        "stderr": stderr,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandboxes_read_write_list_search_and_blocks_traversal() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_sandboxed(dir.path(), "../outside.txt").unwrap_err(),
            "path_traversal_denied"
        );
        write_file_tool(dir.path(), "sub/hello.txt", "alpha\nbeta needle\ngamma\n").unwrap();
        let read = read_file_tool(dir.path(), "sub/hello.txt", Some(2), Some(1)).unwrap();
        assert_eq!(read["content"], "2: beta needle");
        let list = list_dir_tool(dir.path(), "sub").unwrap();
        assert_eq!(list["entries"][0]["name"], "hello.txt");
        let hits = search_text_tool(dir.path(), "needle", 10).unwrap();
        assert_eq!(hits["hits"][0]["path"], "sub/hello.txt");
        assert_eq!(hits["hits"][0]["line"], 2);
    }
}
