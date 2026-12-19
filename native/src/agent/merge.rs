//! Reverse one agent turn without opening or editing the user's project.
use std::{
    env, fs, io,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) enum ResultBytes {
    Before,
    Current,
    Merged(Vec<u8>),
}

#[derive(Debug, PartialEq)]
pub(super) enum Failure {
    ChangedFile,
    NonText,
    MissingGit,
    Conflict,
}

fn git_path() -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

fn merge(git: PathBuf, before: &[u8], after: &[u8], current: &[u8]) -> io::Result<Vec<u8>> {
    let scratch = tempfile::Builder::new().prefix("pg-undo-").tempdir()?;
    let dir = scratch.path();
    for (name, bytes) in [("before", before), ("after", after), ("current", current)] {
        fs::write(dir.join(name), bytes)?;
    }
    let mut command = Command::new(git);
    command.current_dir(dir).env_clear();
    for key in ["PATH", "SystemRoot", "WINDIR", "TEMP", "TMP", "PATHEXT"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-config"))
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", dir)
        .args(["merge-file", "--", "current", "after", "before"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return fs::read(dir.join("current")),
            Ok(Some(_)) => return Err(io::Error::other("merge conflict")),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("merge failed"));
            }
        }
    }
}

pub(super) fn undo(
    before: Option<&[u8]>,
    after: Option<&[u8]>,
    current: Option<&[u8]>,
) -> Result<ResultBytes, Failure> {
    if after == current {
        return Ok(ResultBytes::Before);
    }
    if before == after {
        return Ok(ResultBytes::Current);
    }
    let (Some(before), Some(after), Some(current)) = (before, after, current) else {
        return Err(Failure::ChangedFile);
    };
    for bytes in [before, after, current] {
        if bytes.len() > 2 * 1024 * 1024
            || bytes.contains(&0)
            || std::str::from_utf8(bytes).is_err()
        {
            return Err(Failure::NonText);
        }
    }
    let git = git_path().ok_or(Failure::MissingGit)?;
    merge(git, before, after, current)
        .map(ResultBytes::Merged)
        .map_err(|_| Failure::Conflict)
}
