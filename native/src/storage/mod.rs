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

fn regular(path: &Path, directory: bool) -> io::Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(crypto::corrupt());
        }
    }
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(crypto::corrupt());
    }
    Ok(true)
}

fn directory(path: &Path) -> io::Result<()> {
    if !regular(path, true)? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)?;
    }
    Ok(())
}

pub fn verify(root: &Path) -> io::Result<()> {
    if !regular(root, true)? {
        return Ok(());
    }
    vault::verify(root)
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
