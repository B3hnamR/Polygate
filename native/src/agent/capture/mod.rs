#[path = "../blobs.rs"]
mod blobs;
mod store;
#[cfg(test)]
mod tests;
mod walk;

use blobs::link;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::PathBuf,
};
use store::{Saved, Store};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    folder: PathBuf,
    root: PathBuf,
    key: String,
    files: usize,
    bytes: u64,
}

#[derive(Default, Serialize)]
struct Backup {
    files: BTreeMap<String, Saved>,
    excluded: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    limited: bool,
}

fn capture(request: Request) -> io::Result<Backup> {
    let Request {
        folder,
        root,
        key,
        files,
        bytes,
    } = request;
    if !folder.is_absolute()
        || !root.is_absolute()
        || key.len() != 64
        || !key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || files > 20000
        || bytes > 256 * 1024 * 1024
    {
        return Err(io::Error::other("Invalid backup request"));
    }
    let meta = fs::symlink_metadata(&folder)?;
    if !meta.is_dir() || link(&meta) {
        return Err(io::Error::other("Invalid working folder"));
    }
    let source = folder.canonicalize()?;
    let mut store = Store::open(&root, &folder, &key)?;
    let storage = root.canonicalize()?;
    if source.starts_with(&storage) {
        return Err(io::Error::other("Cannot back up the Agent store"));
    }
    let backup = walk::snapshot(&source, &storage, &mut store, files, bytes);
    // Baselines accelerate the next capture. The turn already owns its saved files.
    let _ = store.finish();
    Ok(backup)
}

pub fn run() -> io::Result<()> {
    const LIMIT: u64 = 256 * 1024;
    let mut input = Vec::new();
    io::stdin().take(LIMIT + 1).read_to_end(&mut input)?;
    if input.len() as u64 > LIMIT {
        return Err(io::Error::other("Backup request too large"));
    }
    let request = serde_json::from_slice(&input).map_err(io::Error::other)?;
    serde_json::to_writer(io::stdout().lock(), &capture(request)?).map_err(io::Error::other)
}
