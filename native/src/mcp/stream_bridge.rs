use super::stream::Decoder;
use std::{cell::RefCell, collections::HashMap};

#[derive(Default)]
struct Streams {
    next: u32,
    streams: HashMap<u32, Decoder>,
}
thread_local! {static ACTIVE:RefCell<Streams>=RefCell::new(Streams::default());}

impl Streams {
    fn open(&mut self, sse: bool) -> i32 {
        if self.streams.len() >= 4096 {
            return -1;
        }
        loop {
            self.next = self.next % (i32::MAX as u32) + 1;
            if !self.streams.contains_key(&self.next) {
                self.streams.insert(self.next, Decoder::new(sse));
                return self.next as i32;
            }
        }
    }
}

/// # Safety
/// Caller retains a readable input (feed) or writable output (drain) during
/// this call. All operations for a stream occur on its owning worker thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mcp_stream_v1(op: u32, id: u32, data: *mut u8, len: u64) -> i32 {
    if len > i32::MAX as u64 || (len != 0 && data.is_null()) {
        return -1;
    }
    std::panic::catch_unwind(|| {
        ACTIVE.with(|cell| {
            let mut state = cell.borrow_mut();
            match op {
                1 | 2 => state.open(op == 1),
                3 => {
                    let Some(stream) = state.streams.get_mut(&id) else {
                        return -1;
                    };
                    if len == 0 {
                        return 0;
                    }
                    // SAFETY: the caller keeps the input readable through the call.
                    let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) };
                    stream.feed(bytes).unwrap_or(-1)
                }
                4 => {
                    let Some(stream) = state.streams.get_mut(&id) else {
                        return -1;
                    };
                    if len == 0 || len as usize != stream.output.len() {
                        return -1;
                    }
                    // SAFETY: the caller supplies disjoint storage of exactly this extent.
                    unsafe {
                        std::ptr::copy_nonoverlapping(stream.output.as_ptr(), data, len as usize)
                    };
                    stream.output.clear();
                    len as i32
                }
                5 => {
                    state.streams.remove(&id);
                    0
                }
                _ => -1,
            }
        })
    })
    .unwrap_or(-1)
}
