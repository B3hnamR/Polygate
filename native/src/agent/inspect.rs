//! One-shot, pipe-only Git inspection, entered before Tauri startup.
#[path = "git_command.rs"]
mod git_command;
#[path = "git_output.rs"]
mod git_output;
#[path = "git_path.rs"]
mod git_path;

use git_command::Git;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    folder: PathBuf,
    file: Option<String>,
    confirmed: bool,
}

fn inside(file: &str) -> bool {
    if file.is_empty() || file.contains('\0') {
        return false;
    }
    let mut depth = 0;
    for part in Path::new(file).components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

async fn inspect(request: Request) -> Result<Value, &'static str> {
    if !request.confirmed || !request.folder.is_absolute() {
        return Err("Git inspection requires a confirmed working folder.");
    }
    let git = Git {
        exe: git_path::find().ok_or(
            "Git is not installed or is not on PATH. Recorded Agent changes are still available.",
        )?,
        folder: &request.folder,
    };
    if let Some(file) = request.file {
        if !inside(&file) {
            return Err("Choose a file inside this working folder.");
        }
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "--no-renames",
            "--",
            file.as_str(),
        ];
        let Some(worktree) = git.run(&args).await? else {
            return Ok(json!({"repository":false}));
        };
        args.insert(1, "--cached");
        let staged = git.run(&args).await?.unwrap_or_default();
        return Ok(git_output::diff(&file, &worktree, &staged));
    }
    let Some(status) = git
        .run(&[
            "status",
            "--porcelain=v1",
            "--branch",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=all",
            "--",
            ".",
        ])
        .await?
    else {
        return Ok(json!({"repository":false}));
    };
    let prefix = git
        .run(&["rev-parse", "--show-prefix"])
        .await?
        .unwrap_or_default();
    let log = git
        .run(&[
            "log",
            "-n",
            "10",
            "--format=%h%x09%s",
            "--no-show-signature",
            "--no-decorate",
        ])
        .await?
        .unwrap_or_default();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    Ok(git_output::status(
        &status,
        prefix.trim_end_matches(['\r', '\n']),
        &log,
        now,
    ))
}

pub(crate) fn run() -> io::Result<()> {
    let mut bytes = Vec::new();
    io::stdin().take(262145).read_to_end(&mut bytes)?;
    if bytes.len() > 262144 {
        return Err(io::Error::other("Git request too large"));
    }
    let request =
        serde_json::from_slice(&bytes).map_err(|_| io::Error::other("Invalid Git request"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let response = runtime
        .block_on(inspect(request))
        .unwrap_or_else(|error| json!({"error":error}));
    serde_json::to_writer(io::stdout().lock(), &response).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_relative_paths() {
        for file in ["", "..", "/root", "a/../../file", "a\0b"] {
            assert!(!inside(file))
        }
        assert!(inside("child/../a b.txt"));
    }
}
