mod crypto;
pub(crate) mod database;
mod vault;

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

pub fn verify(root: &Path) -> io::Result<()> {
    if !regular(root, true)? {
        return Ok(());
    }
    vault::verify(root)
}

#[cfg(test)]
mod tests;
