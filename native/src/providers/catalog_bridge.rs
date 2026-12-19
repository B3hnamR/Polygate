//! Parse provider model metadata without handing account objects to the library.
use serde_json::{Value, json};

#[path = "qwenwork/catalog.rs"]
mod qwenwork;
#[path = "workbuddy/catalog.rs"]
mod workbuddy;

use super::provider_bridge::{transform, truthy};
fn whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn normalize(input: &[u8]) -> Option<Vec<u8>> {
    let request: Value = serde_json::from_slice(input).ok()?;
    let rows = request["rows"].as_array()?;
    let result = match request["kind"].as_str()? {
        "workbuddy" => workbuddy::models(rows, request["region"].as_str()?),
        "qwenwork" => qwenwork::models(rows),
        _ => return None,
    };
    let value = match result {
        Ok(models) => json!({"models":models}),
        Err(error) => json!({"error":error}),
    };
    serde_json::to_vec(&value).ok()
}

/// # Safety
/// Caller retains separate readable input and writable output buffers during
/// this call. A negative result requests that absolute buffer size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_provider_catalog_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: caller provides the required disjoint live buffers.
    unsafe { transform(normalize, input, len, out, capacity) }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
