//! Synchronous copies used for post-images, patch previews and rollback journals.
use super::blobs::{directory, save, valid};
use crate::files::regular;
use serde::Deserialize;
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "action", rename_all = "lowercase")]
enum Request {
    Save { root: PathBuf },
    Size { root: PathBuf, id: String },
    Read { root: PathBuf, id: String },
}

fn invalid() -> io::Error {
    io::Error::other("Invalid Agent copy")
}

fn open(root: PathBuf, id: &str) -> io::Result<fs::File> {
    let dir = root.join("backups");
    let file = dir.join(id);
    if !root.is_absolute()
        || !valid(id)
        || !regular(&root, true)?
        || !regular(&dir, true)?
        || !regular(&file, false)?
    {
        return Err(invalid());
    }
    fs::File::open(file)
}

fn apply(req: Request, data: &[u8], out: &mut [u8]) -> io::Result<i32> {
    match req {
        Request::Save { root } => {
            if !root.is_absolute() || out.len() != 64 {
                return Err(invalid());
            }
            directory(&root)?;
            let dir = root.join("backups");
            directory(&dir)?;
            out.copy_from_slice(save(&dir, data, true)?.as_bytes());
            Ok(64)
        }
        Request::Size { root, id } => {
            let size = open(root, &id)?.metadata()?.len();
            i32::try_from(size).map_err(|_| invalid())
        }
        Request::Read { root, id } => {
            let mut file = open(root, &id)?;
            if file.metadata()?.len() != out.len() as u64 {
                return Err(invalid());
            }
            file.read_exact(out)?;
            if file.read(&mut [0])? != 0 || super::blobs::hash(out) != id {
                out.fill(0);
                return Err(invalid());
            }
            Ok(out.len() as i32)
        }
    }
}

/// # Safety
/// Caller retains readable request and data buffers and a separate initialized
/// output buffer for this call. Empty buffers do not require a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_copy_v1(
    req: *const u8,
    n: u64,
    data: *const u8,
    size: u64,
    out: *mut u8,
    cap: u64,
) -> i32 {
    if req.is_null()
        || n > 256 * 1024
        || size > isize::MAX as u64
        || cap > i32::MAX as u64
        || (size != 0 && data.is_null())
        || (cap != 0 && out.is_null())
    {
        return -1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: disjoint caller-owned buffers of the lengths checked above.
        let json = unsafe { std::slice::from_raw_parts(req, n as usize) };
        let Ok(request) = serde_json::from_slice(json) else {
            return -1;
        };
        let input = if size == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(data, size as usize) }
        };
        let output = if cap == 0 {
            &mut [][..]
        } else {
            unsafe { std::slice::from_raw_parts_mut(out, cap as usize) }
        };
        apply(request, input, output).unwrap_or(-1)
    })
    .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_digest_even_when_a_copy_has_the_expected_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let mut key = [0; 64];
        apply(Request::Save { root: root.clone() }, b"abc", &mut key).unwrap();
        let id = String::from_utf8(key.to_vec()).unwrap();
        let read = || Request::Read {
            root: root.clone(),
            id: id.clone(),
        };
        let mut out = [0; 3];
        apply(read(), &[], &mut out).unwrap();
        assert_eq!(&out, b"abc");
        fs::write(root.join("backups").join(&id), b"bad").unwrap();
        assert!(apply(read(), &[], &mut out).is_err());
        assert_eq!(out, [0; 3]);
        assert!(open(root.clone(), "../test").is_err());
    }
}
