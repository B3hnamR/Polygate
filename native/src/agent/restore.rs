//! Single-file writes for the existing staged undo journal. Empty hash means absent.
use crate::files::{directory, regular};
use ring::digest::{Context, SHA256, digest};
use serde::Deserialize;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    folder: PathBuf,
    file: String,
    expected: String,
    hash: String,
    mode: u32,
}

fn invalid() -> io::Error {
    io::Error::other("Unsafe or changed undo target")
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn destination(req: &Request, create: bool) -> io::Result<PathBuf> {
    if !req.folder.is_absolute() || !regular(&req.folder, true)? || req.file.contains(['\\', '\0'])
    {
        return Err(invalid());
    }
    let mut path = req.folder.clone();
    let mut parts = req.file.split('/').peekable();
    while let Some(name) = parts.next() {
        if !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        ) || (cfg!(windows) && (name.contains(':') || name.ends_with(['.', ' '])))
        {
            return Err(invalid());
        }
        path.push(name);
        if parts.peek().is_some() {
            if create {
                directory(&path)?;
            } else {
                regular(&path, true)?;
            }
        }
    }
    Ok(path)
}

fn check(req: &Request) -> io::Result<PathBuf> {
    let path = destination(req, false)?;
    if regular(&path, false)? {
        if req.expected.is_empty() {
            return Err(invalid());
        }
        let mut file = fs::File::open(&path)?;
        let mut ctx = Context::new(&SHA256);
        let mut buffer = [0; 16384];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            ctx.update(&buffer[..n]);
        }
        if hex(ctx.finish().as_ref()) != req.expected {
            return Err(invalid());
        }
    } else if !req.expected.is_empty() {
        return Err(invalid());
    }
    Ok(path)
}

fn replace(path: &Path, op: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    #[cfg(windows)]
    let old = if regular(path, false)? {
        let perms = fs::symlink_metadata(path)?.permissions();
        if perms.readonly() {
            let mut writable = perms.clone();
            #[allow(clippy::permissions_set_readonly_false)]
            writable.set_readonly(false);
            fs::set_permissions(path, writable)?;
            Some(perms)
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(not(windows))]
    let _ = path;
    let result = op();
    #[cfg(windows)]
    if result.is_err()
        && let Some(perms) = old
    {
        let _ = fs::set_permissions(path, perms);
    }
    result
}

fn restore(req: Request, data: &[u8]) -> io::Result<()> {
    if req.hash.is_empty() {
        if !data.is_empty() {
            return Err(invalid());
        }
        let path = check(&req)?;
        return if req.expected.is_empty() {
            Ok(())
        } else {
            replace(&path, || fs::remove_file(&path))
        };
    }
    if req.mode > 0o777 || hex(digest(&SHA256, data).as_ref()) != req.hash {
        return Err(invalid());
    }
    check(&req)?;
    let path = destination(&req, true)?;
    let mut temp = NamedTempFile::new_in(path.parent().ok_or_else(invalid)?)?;
    temp.write_all(data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(req.mode))?;
    }
    temp.as_file().sync_all()?;
    check(&req)?;
    let publish = || {
        if req.expected.is_empty() {
            temp.persist_noclobber(&path)
        } else {
            temp.persist(&path)
        }
        .map(|_| ())
        .map_err(|e| e.error)
    };
    if req.expected.is_empty() {
        publish()?;
    } else {
        replace(&path, publish)?;
    }
    #[cfg(windows)]
    {
        let mut perms = fs::metadata(&path)?.permissions();
        perms.set_readonly(req.mode & 0o200 == 0);
        fs::set_permissions(&path, perms)?;
    }
    Ok(())
}

/// # Safety
/// Caller retains readable JSON and content buffers for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_restore_v1(
    input: *const u8,
    n: u64,
    data: *const u8,
    size: u64,
) -> i32 {
    if input.is_null()
        || n > 256 * 1024
        || size > isize::MAX as u64
        || (size != 0 && data.is_null())
    {
        return -1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: checked sizes and caller-owned readable buffers.
        let json = unsafe { std::slice::from_raw_parts(input, n as usize) };
        let bytes = if size == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(data, size as usize) }
        };
        let Ok(req) = serde_json::from_slice(json) else {
            return -1;
        };
        if restore(req, bytes).is_ok() { 0 } else { -1 }
    })
    .unwrap_or(-1)
}

#[cfg(test)]
#[path = "restore_tests.rs"]
mod tests;
