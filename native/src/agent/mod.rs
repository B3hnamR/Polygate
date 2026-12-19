//! Binary undo ABI. Absence and a present zero-byte file are distinct.
mod blob_bridge;
mod blobs;
mod diff;
mod git_path;
mod merge;
mod permissions;
mod policy;
mod references;
mod restore;
mod retention;
#[cfg(test)]
mod tests;
use merge::{Failure, ResultBytes};

/// # Safety
/// Caller retains three readable byte buffers and separate writable output
/// for the call. Input buffers may alias one another. Bit i of present denotes
/// a file, in before / after / current order. An empty buffer needs no pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_undo_v1(
    present: u32,
    before: *const u8,
    nb: u64,
    after: *const u8,
    na: u64,
    current: *const u8,
    nc: u64,
    output: *mut u8,
    capacity: u64,
) -> i32 {
    if present > 7 {
        return -7;
    }
    std::panic::catch_unwind(|| {
        let mut files: [Option<&[u8]>; 3] = [None; 3];
        for (i, (ptr, len)) in [(before, nb), (after, na), (current, nc)]
            .into_iter()
            .enumerate()
        {
            if len > isize::MAX as u64 || (len > 0 && ptr.is_null()) {
                return -7;
            }
            if present & (1 << i) != 0 {
                // SAFETY: lifetime and valid readable extent are caller requirements.
                files[i] = Some(if len == 0 {
                    &[]
                } else {
                    unsafe { std::slice::from_raw_parts(ptr, len as usize) }
                });
            }
        }
        match merge::undo(files[0], files[1], files[2]) {
            Ok(ResultBytes::Before) => -1,
            Ok(ResultBytes::Current) => -2,
            Err(Failure::ChangedFile) => -3,
            Err(Failure::NonText) => -4,
            Err(Failure::MissingGit) => -5,
            Err(Failure::Conflict) => -6,
            Ok(ResultBytes::Merged(bytes)) => {
                if bytes.len() as u64 > capacity || bytes.len() > i32::MAX as usize {
                    return -7;
                }
                if !bytes.is_empty() {
                    if output.is_null() {
                        return -7;
                    }
                    // SAFETY: the owned result cannot overlap the caller's output.
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i32
            }
        }
    })
    .unwrap_or(-7)
}
