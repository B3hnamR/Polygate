//! MCP policy boundary. No server transport secrets or tool arguments.
mod names;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Names { rows: Vec<[String; 3]> },
}
fn convert(input: &[u8]) -> Option<Vec<u8>> {
    match serde_json::from_slice(input).ok()? {
        Request::Names { rows } => serde_json::to_vec(&names::assign(&rows)).ok(),
    }
}

/// # Safety
/// Caller retains separate readable input and writable output until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mcp_v1(input: *const u8, len: u64, out: *mut u8, capacity: u64) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}
