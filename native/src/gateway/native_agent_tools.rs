//! Workspace tools with explicit permission for external access and protected state exclusions.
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

fn canonical_or_ancestor(path: &Path) -> Result<PathBuf, &'static str> {
    if path.exists() {
        return fs::canonicalize(path).map_err(|_| "invalid_path");
    }
    let mut tail = Vec::new();
    let mut cur = path;
    loop {
        if cur.try_exists().map_err(|_| "invalid_path")? {
            let mut base = fs::canonicalize(cur).map_err(|_| "invalid_path")?;
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return Ok(base);
        }
        if cur.is_symlink() {
            return Err("invalid_path");
        }
        let Some(name) = cur.file_name() else {
            return Err("invalid_path");
        };
        if name == ".." {
            return Err("path_traversal_denied");
        }
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return Err("invalid_path");
        };
        cur = parent;
    }
}

fn is_protected_path(target: &Path, state_dir: Option<&Path>) -> bool {
    if let Some(sd) = state_dir {
        let Ok(state) = canonical_or_ancestor(sd) else {
            return true;
        };
        if target.starts_with(state) {
            return true;
        }
    }
    let mut profiles = Vec::new();
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        profiles.push(base.join("Polygate"));
        profiles.push(base.join("Polygate-v2"));
    }
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME") {
        let share = PathBuf::from(home).join(".local").join("share");
        profiles.push(share.join("polygate"));
        profiles.push(share.join("polygate-v2"));
    }
    for prof in profiles {
        if let Ok(canon) = fs::canonicalize(&prof)
            && target.starts_with(&canon)
        {
            return true;
        }
    }
    false
}

/// Resolves a relative or absolute path. Returns `(resolved_path, is_external)`.
/// PolyGate's own state/vault directories are always denied.
pub fn resolve_path(
    workspace_root: &Path,
    raw: &str,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<(PathBuf, bool), &'static str> {
    let root = fs::canonicalize(workspace_root).map_err(|_| "invalid_workspace")?;
    let trimmed = raw.trim();
    let candidate = if trimmed.is_empty() || trimmed == "." {
        root.clone()
    } else if Path::new(trimmed).is_absolute() {
        PathBuf::from(trimmed)
    } else {
        root.join(trimmed)
    };
    let resolved = canonical_or_ancestor(&candidate)?;
    if is_protected_path(&resolved, state_dir) {
        return Err("protected_path_denied");
    }
    if resolved.starts_with(&root) {
        return Ok((resolved, false));
    }
    if !allow_external {
        return Err("external_path_denied");
    }
    Ok((resolved, true))
}

fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let clean = s.strip_prefix(r"\\?\").unwrap_or(&s);
    clean.replace('\\', "/")
}

pub fn read_file_tool(
    workspace_root: &Path,
    rel: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<Value, &'static str> {
    let path = resolve_sandboxed(workspace_root, rel)?;
    read_file_at(&path, rel, offset, limit)
}

pub fn read_file_with_access(
    workspace_root: &Path,
    rel: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<Value, &'static str> {
    let (path, _) = resolve_path(workspace_root, rel, allow_external, state_dir)?;
    read_file_at(&path, rel, offset, limit)
}

fn read_file_at(
    path: &Path,
    label: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<Value, &'static str> {
    let meta = fs::metadata(path).map_err(|_| "not_found")?;
    if !meta.is_file() {
        return Err("not_a_file");
    }
    if meta.len() > MAX_READ_BYTES {
        return Err("file_too_large");
    }
    let text = fs::read_to_string(path).map_err(|_| "read_failed")?;
    let start = offset.unwrap_or(1).saturating_sub(1);
    let take = limit.unwrap_or(2000).min(2000);
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .skip(start)
        .take(take)
        .map(|(i, line)| format!("{}: {line}", i + 1))
        .collect();
    Ok(json!({ "path": label, "lines": lines.len(), "content": lines.join("\n") }))
}

pub fn write_file_tool(
    workspace_root: &Path,
    rel: &str,
    content: &str,
) -> Result<Value, &'static str> {
    let path = resolve_sandboxed(workspace_root, rel)?;
    write_file_at(&path, rel, content)
}

pub fn write_file_with_access(
    workspace_root: &Path,
    rel: &str,
    content: &str,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<Value, &'static str> {
    let (path, _) = resolve_path(workspace_root, rel, allow_external, state_dir)?;
    write_file_at(&path, rel, content)
}

pub(super) fn write_file_at(
    path: &Path,
    label: &str,
    content: &str,
) -> Result<Value, &'static str> {
    let parent = path.parent().ok_or("invalid_path")?;
    fs::create_dir_all(parent).map_err(|_| "mkdir_failed")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "write_failed")?;
    tmp.write_all(content.as_bytes())
        .map_err(|_| "write_failed")?;
    tmp.as_file().sync_all().map_err(|_| "write_failed")?;
    tmp.persist(path).map_err(|_| "write_failed")?;
    Ok(json!({ "path": label, "bytes": content.len() }))
}

pub fn list_dir_tool(workspace_root: &Path, rel: &str) -> Result<Value, &'static str> {
    let dir = resolve_sandboxed(workspace_root, rel)?;
    list_dir_at(&dir, rel)
}

pub fn list_dir_with_access(
    workspace_root: &Path,
    rel: &str,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<Value, &'static str> {
    let (dir, _) = resolve_path(workspace_root, rel, allow_external, state_dir)?;
    list_dir_at(&dir, rel)
}

fn list_dir_at(dir: &Path, label: &str) -> Result<Value, &'static str> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir).map_err(|_| "read_dir_failed")? {
        let Ok(entry) = item else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        entries.push(json!({ "name": name, "dir": is_dir }));
        if entries.len() >= 500 {
            break;
        }
    }
    Ok(json!({ "path": label, "entries": entries }))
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
    search_text_with_access(workspace_root, subpath, needle, max_hits, false, None)
}

pub fn search_text_with_access(
    workspace_root: &Path,
    subpath: &str,
    needle: &str,
    max_hits: usize,
    allow_external: bool,
    state_dir: Option<&Path>,
) -> Result<Value, &'static str> {
    if needle.is_empty() {
        return Err("empty_query");
    }
    let root = fs::canonicalize(workspace_root).map_err(|_| "invalid_workspace")?;
    let (start_dir, is_ext) = resolve_path(workspace_root, subpath, allow_external, state_dir)?;
    let mut stack = vec![start_dir.clone()];
    let mut hits = Vec::new();
    let cap = max_hits.clamp(1, 200);
    let mut seen = std::collections::HashSet::new();
    while let Some(dir) = stack.pop() {
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(canon) = fs::canonicalize(&path) else {
                continue;
            };
            if !canon.starts_with(&start_dir) || is_protected_path(&canon, state_dir) {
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
                let shown = if is_ext {
                    display_path(&canon)
                } else {
                    canon
                        .strip_prefix(&root)
                        .unwrap_or(&canon)
                        .to_string_lossy()
                        .replace('\\', "/")
                };
                for (i, line) in text.lines().enumerate() {
                    if line.contains(needle) {
                        hits.push(json!({
                            "path": shown,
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
    fn nested_state_stays_protected_even_in_a_trusted_parent() {
        let ws = tempfile::tempdir().unwrap();
        let state = ws.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("vault.key"), "secret").unwrap();
        for path in ["state", "state/vault.key", "state/new/file"] {
            assert_eq!(
                resolve_path(ws.path(), path, true, Some(&state)),
                Err("protected_path_denied")
            );
        }
        assert!(resolve_path(&state, ".", false, Some(&state)).is_err());
        let result =
            search_text_with_access(ws.path(), ".", "secret", 5, true, Some(&state)).unwrap();
        assert_eq!(result["hits"], json!([]));
    }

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

    #[test]
    fn resolves_external_paths_and_blocks_protected_state_dir() {
        let ws = tempfile::tempdir().unwrap();
        let ext = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("in.txt"), "inside").unwrap();
        fs::write(ext.path().join("out.txt"), "outside needle").unwrap();
        fs::write(state.path().join("vault.key"), "secret").unwrap();

        // Absolute path inside workspace is NOT external.
        let abs_in = ws.path().join("in.txt");
        let (_, is_ext) = resolve_path(
            ws.path(),
            &abs_in.to_string_lossy(),
            false,
            Some(state.path()),
        )
        .unwrap();
        assert!(!is_ext);

        // External path denied when allow_external == false.
        let ext_str = ext.path().to_string_lossy().into_owned();
        assert_eq!(
            resolve_path(ws.path(), &ext_str, false, Some(state.path())).unwrap_err(),
            "external_path_denied"
        );

        // External path works when allow_external == true.
        let ext_file = ext.path().join("out.txt").to_string_lossy().into_owned();
        let rd = read_file_with_access(ws.path(), &ext_file, None, None, true, Some(state.path()))
            .unwrap();
        assert!(rd["content"].as_str().unwrap().contains("outside needle"));
        let ls = list_dir_with_access(ws.path(), &ext_str, true, Some(state.path())).unwrap();
        assert_eq!(ls["entries"][0]["name"], "out.txt");
        let hits =
            search_text_with_access(ws.path(), &ext_str, "needle", 10, true, Some(state.path()))
                .unwrap();
        assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
        let new_ext = ext
            .path()
            .join("created.txt")
            .to_string_lossy()
            .into_owned();
        write_file_with_access(ws.path(), &new_ext, "hi ext", true, Some(state.path())).unwrap();
        assert_eq!(
            fs::read_to_string(ext.path().join("created.txt")).unwrap(),
            "hi ext"
        );

        // PolyGate's own state/vault directory is ALWAYS denied even when allow_external == true.
        let vault_path = state
            .path()
            .join("vault.key")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            resolve_path(ws.path(), &vault_path, true, Some(state.path())).unwrap_err(),
            "protected_path_denied"
        );
    }
}
