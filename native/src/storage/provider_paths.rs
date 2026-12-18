//! Only the v2 profile supplied by the host is eligible for migration.
use super::{directory, layout::builtin, regular};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const LAYOUT: &str = include_str!("../../../backend/storage/provider-layout.json");

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid provider data path")
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => regular(path, meta.is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn vacant(path: &Path) -> io::Result<()> {
    if exists(path)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "Both old and new v2 data exist for {}. Neither copy was overwritten.",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn plan(root: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    if !regular(root, true)? {
        return Err(invalid());
    }
    let base = root.join("providers");
    directory(&base)?;
    let layout: BTreeMap<String, Vec<String>> = serde_json::from_str(LAYOUT)?;
    let mut moves = Vec::new();
    for (provider, paths) in layout {
        if !builtin(&provider) {
            return Err(invalid());
        }
        let folder = base.join(provider);
        let data = folder.join("data");
        directory(&folder)?;
        directory(&data)?;
        for relative in paths {
            let nested = relative.starts_with("proxies/");
            let leaf = relative.strip_prefix("proxies/").unwrap_or(&relative);
            if leaf.is_empty()
                || matches!(leaf, "." | "..")
                || !leaf
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err(invalid());
            }
            if nested && !regular(&root.join("proxies"), true)? {
                continue;
            }
            let source = root.join(&relative);
            if !exists(&source)? {
                continue;
            }
            if nested {
                directory(&data.join("proxies"))?;
            }
            let target = data.join(&relative);
            vacant(&target)?;
            moves.push((source, target));
        }
    }
    Ok(moves)
}

pub(super) fn prepare(root: &Path) -> io::Result<()> {
    // Discover all existing conflicts first. Interrupted same-volume renames
    // are repeatable because only remaining source paths are considered.
    for (source, target) in plan(root)? {
        vacant(&target)?;
        fs::rename(source, target)?;
    }
    Ok(())
}
