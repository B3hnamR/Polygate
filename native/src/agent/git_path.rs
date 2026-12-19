use std::{env, path::PathBuf};

// Never search relative to the workspace being inspected.
pub(super) fn find() -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}
