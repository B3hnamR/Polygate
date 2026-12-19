use ring::digest::{Context, SHA256, digest};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::Path,
    time::SystemTime,
};
use tempfile::NamedTempFile;

pub(super) fn hash(data: &[u8]) -> String {
    digest(&SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(super) fn directory(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(path)?;
    }
    let meta = fs::symlink_metadata(path)?;
    if link(&meta) || !meta.is_dir() {
        return Err(io::Error::other("Invalid backup directory"));
    }
    Ok(())
}

pub(super) fn valid(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn refresh(blobs: &Path, id: &str, size: u64) -> bool {
    if !valid(id) {
        return false;
    }
    let blob = blobs.join(id);
    let Ok(meta) = fs::symlink_metadata(&blob) else {
        return false;
    };
    if !meta.is_file() || link(&meta) || meta.len() != size {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    let Ok(file) = File::options().read(true).write(true).open(blob) else {
        return false;
    };
    let mut reader = (&file).take(size + 1);
    let mut buf = [0; 16384];
    let mut ctx = Context::new(&SHA256);
    loop {
        let Ok(n) = reader.read(&mut buf) else {
            return false;
        };
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    if reader.limit() != 1
        || ctx
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != id
    {
        return false;
    }
    file.set_modified(SystemTime::now()).is_ok()
}

pub(super) fn save(blobs: &Path, data: &[u8], durable: bool) -> io::Result<String> {
    let id = hash(data);
    if !refresh(blobs, &id, data.len() as u64) {
        let mut temp = NamedTempFile::new_in(blobs)?;
        temp.write_all(data)?;
        if durable {
            temp.as_file().sync_all()?;
        }
        temp.persist(blobs.join(&id)).map_err(|e| e.error)?;
    }
    Ok(id)
}
