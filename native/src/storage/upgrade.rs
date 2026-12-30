//! Offline snapshot before the Windows desktop first prepares a beta profile.
use super::{directory, regular, verify};
use ring::digest::{Context, SHA256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SNAPSHOT: &str = "pre-rust-upgrade";
const COMPLETE: &[u8] = b"Polygate 2.0.0 profile backup\n";
type Inventory = BTreeMap<PathBuf, Option<Vec<u8>>>;

fn changed() -> io::Error {
    io::Error::other("The profile changed during backup. Exit Polygate completely and retry.")
}

fn digest(source: &Path, target: Option<&Path>) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Refuse existing writers, including a running Electron gateway.
        options.share_mode(1);
    }
    let mut input = options.open(source)?;
    let mut output = target.map(File::create_new).transpose()?;
    let mut hash = Context::new(&SHA256);
    let mut buffer = vec![0; 65536];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        if let Some(file) = output.as_mut() {
            file.write_all(&buffer[..n])?;
        }
    }
    if let Some(file) = output {
        file.sync_all()?;
    }
    Ok(hash.finish().as_ref().to_vec())
}

fn inventory(
    root: &Path,
    destination: Option<&Path>,
    skip: Option<&Path>,
) -> io::Result<Inventory> {
    let mut entries = Inventory::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(parent) = pending.pop() {
        for entry in fs::read_dir(root.join(&parent))? {
            let item = entry?;
            let path = item.path();
            if Some(path.as_path()) == skip {
                continue;
            }
            let relative = parent.join(item.file_name());
            let target = destination.map(|dir| dir.join(&relative));
            let folder = item.file_type()?.is_dir();
            // Includes Windows junctions. Never follow links out of the profile.
            if !regular(&path, folder)? {
                return Err(changed());
            }
            let value = if folder {
                if let Some(dir) = target {
                    directory(&dir)?;
                }
                pending.push(relative.clone());
                None
            } else {
                Some(digest(&path, target.as_deref())?)
            };
            entries.insert(relative, value);
        }
    }
    Ok(entries)
}

// A beta vault can replace a fresh native installation. Check the authenticated
// file, not a flag left by an earlier install.
fn split_manifest(root: &Path) -> io::Result<bool> {
    let path = root.join("settings.vault");
    if !regular(&path, false)? {
        return Ok(false);
    }
    let master = root.join("vault.key");
    if !regular(&master, false)? {
        return Err(super::crypto::corrupt());
    }
    let bytes = super::crypto::open(&fs::read(master)?, fs::read(path)?)?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| super::crypto::corrupt())?;
    Ok(manifest["providerFiles"].is_array())
}

pub(crate) fn backup_once(profile: &Path) -> io::Result<()> {
    if !regular(profile, true)? {
        return Err(changed());
    }
    let backups = profile.join("backups");
    let final_dir = backups.join(SNAPSHOT);
    if regular(&backups, true)? && regular(&final_dir, true)? {
        let marker = final_dir.join("complete");
        if regular(&marker, false)?
            && fs::read(marker)? == COMPLETE
            && regular(&final_dir.join("profile"), true)?
        {
            return Ok(());
        }
        return Err(io::Error::other(
            "Incomplete pre-upgrade backup. Preserve it and move it aside before retrying.",
        ));
    }
    let state = profile.join("state");
    if regular(&state, true)? {
        if split_manifest(&state)? {
            return Ok(());
        }
    } else if fs::read_dir(profile)?.next().is_none() {
        return Ok(());
    }
    directory(&backups)?;
    // Stage alongside the final name. Only a verified copy may appear there.
    let stage = tempfile::Builder::new()
        .prefix(".upgrade-")
        .tempdir_in(&backups)?;
    let copy = stage.path().join("profile");
    directory(&copy)?;
    let expected = inventory(profile, Some(&copy), Some(stage.path()))?;
    if inventory(&copy, None, None)? != expected
        || inventory(profile, None, Some(stage.path()))? != expected
    {
        return Err(changed());
    }
    verify(&copy.join("state"))?;
    let mut marker = File::create_new(stage.path().join("complete"))?;
    marker.write_all(COMPLETE)?;
    marker.sync_all()?;
    drop(marker);
    fs::rename(stage.path(), final_dir)?;
    Ok(())
}

#[cfg(test)]
#[path = "upgrade_tests.rs"]
mod tests;
