//! An incremental sweep runs on the worker thread. The worker yields between
//! batches and cancels the sweep if another snapshot starts.
use super::blobs::valid;
use crate::files::regular;
use serde::Deserialize;
use std::{
    cell::RefCell,
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const BATCH: usize = 200;
const GRACE_MS: u128 = 3_600_000;

#[derive(Deserialize)]
struct Entry {
    hash: String,
}
#[derive(Deserialize)]
struct Baseline {
    files: std::collections::HashMap<String, Entry>,
}

struct Sweep {
    root: PathBuf,
    now: u64,
    pending: Vec<String>,
}

fn invalid() -> io::Error {
    io::Error::other("Incomplete Agent backup references")
}

fn baselines(dir: &Path, keep: bool, refs: &mut HashSet<String>) -> io::Result<()> {
    if !regular(dir, true)? {
        return Ok(());
    }
    let mut dated = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if !path.file_stem().and_then(|s| s.to_str()).is_some_and(valid) || !regular(&path, false)?
        {
            return Err(invalid());
        }
        dated.push((fs::metadata(&path)?.modified()?, path));
    }
    dated.sort_unstable_by(|a, b| b.cmp(a));
    let count = if keep { 5 } else { 0 };
    for (_, path) in dated.iter().take(count) {
        let file = fs::File::open(path)?;
        if file.metadata()?.len() > 64 * 1024 * 1024 {
            return Err(invalid());
        }
        let saved: Baseline =
            serde_json::from_reader(io::BufReader::new(file)).map_err(|_| invalid())?;
        for entry in saved.files.into_values() {
            if !valid(&entry.hash) {
                return Err(invalid());
            }
            refs.insert(entry.hash);
        }
    }
    for (_, path) in dated.into_iter().skip(count) {
        fs::remove_file(path)?;
    }
    Ok(())
}

impl Sweep {
    fn begin(root: PathBuf, now: u64, keep: bool, mut refs: HashSet<String>) -> io::Result<Self> {
        if !root.is_absolute() || !refs.iter().all(|id| valid(id)) {
            return Err(invalid());
        }
        let mut pending = Vec::new();
        if regular(&root, true)? {
            super::references::collect(&root.join("turns"), &mut refs)?;
            baselines(&root.join("baselines"), keep, &mut refs)?;
            let dir = root.join("backups");
            if regular(&dir, true)? {
                for entry in fs::read_dir(dir)? {
                    if let Ok(name) = entry?.file_name().into_string()
                        && valid(&name)
                        && !refs.contains(&name)
                    {
                        pending.push(name);
                    }
                }
            }
        }
        Ok(Self { root, now, pending })
    }

    fn step(&mut self) -> io::Result<i32> {
        let dir = self.root.join("backups");
        if !regular(&self.root, true)? || !regular(&dir, true)? {
            self.pending.clear();
            return Ok(0);
        }
        let mut removed = 0;
        for _ in 0..BATCH {
            let Some(name) = self.pending.pop() else {
                break;
            };
            let path = dir.join(name);
            if !regular(&path, false)? {
                continue;
            }
            let age = fs::metadata(&path)?
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            if (self.now as u128).saturating_sub(age.as_millis()) >= GRACE_MS
                && fs::remove_file(path).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

thread_local! {static ACTIVE:RefCell<Option<Sweep>>=const{RefCell::new(None)};}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Begin {
        root: PathBuf,
        now: u64,
        keep: bool,
        refs: HashSet<String>,
    },
    Step,
    Cancel,
}

fn dispatch(req: Request) -> io::Result<i32> {
    ACTIVE.with(|cell| {
        let old = cell.take();
        let mut sweep = match req {
            Request::Begin {
                root,
                now,
                keep,
                refs,
            } => Sweep::begin(root, now, keep, refs)?,
            Request::Step => old.ok_or_else(invalid)?,
            Request::Cancel => return Ok(0),
        };
        let removed = sweep.step()?;
        if sweep.pending.is_empty() {
            Ok(removed)
        } else {
            cell.replace(Some(sweep));
            Ok(removed + 256)
        }
    })
}

/// # Safety
/// Caller retains a readable JSON request for the entire call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_prune_v1(input: *const u8, n: u64) -> i32 {
    if input.is_null() || n > 64 * 1024 * 1024 {
        return -1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: caller provides the readable extent.
        let bytes = unsafe { std::slice::from_raw_parts(input, n as usize) };
        let Ok(req) = serde_json::from_slice(bytes) else {
            return -1;
        };
        dispatch(req).unwrap_or(-1)
    })
    .unwrap_or(-1)
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
