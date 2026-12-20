pub(crate) mod activity;
mod crypto;
mod database;
mod layout;
pub(crate) mod models;
#[cfg(test)]
mod provider_path_tests;
mod provider_paths;
mod vault;
#[cfg(test)]
mod vault_parity;
pub(crate) mod vault_smoke;
mod vault_write;
#[cfg(test)]
mod vault_write_tests;

use std::{fs, io, path::Path};

mod files;
use files::{directory, regular};

pub fn verify(root: &Path) -> io::Result<()> {
    if !regular(root, true)? {
        return Ok(());
    }
    vault::load(root).map(drop)
}

pub(crate) fn load_enabled(root: &Path) -> bool {
    vault::load(root)
        .ok()
        .flatten()
        .and_then(|v| v.get("enabled").and_then(|e| e.as_bool()))
        .unwrap_or(true)
}

pub(crate) fn load_settings(root: &Path) -> Option<serde_json::Value> {
    vault::load(root).ok().flatten()
}

pub(crate) fn save_settings(root: &Path, settings: serde_json::Value) -> io::Result<()> {
    vault_write::save(root, settings)
}

pub(crate) fn snapshot_settings(root: &Path, stamp: u64) -> io::Result<()> {
    vault_write::snapshot(root, stamp)
}

// Run once, after the temporary harness has checked that its profile is empty.
pub(crate) async fn prepare(root: &Path) -> sqlx::Result<()> {
    database::prepare(root).await?;
    ensure_key(root)?;
    provider_paths::prepare(root)?;
    Ok(())
}

fn ensure_key(root: &Path) -> io::Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::io::Write;
    let path = root.join("vault.key");
    if regular(&path, false)? {
        if fs::metadata(path)?.len() != 32 {
            return Err(crypto::corrupt());
        }
        return Ok(());
    }
    // Never regenerate a key over an existing manifest or surviving provider shards.
    verify(root)?;
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("Cannot create the v2 vault key"))?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests;
