//! Borrow the model array from the worker's response. No allocation crosses the ABI.
use serde_json::value::RawValue;
use std::collections::HashMap;

fn truthy(value: &&RawValue) -> bool {
    match value.get() {
        "null" | "false" | "\"\"" => false,
        raw => raw.parse::<f64>() != Ok(0.0),
    }
}

fn locate(bytes: &[u8]) -> Option<u64> {
    let source = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let fields: HashMap<String, &RawValue> = serde_json::from_slice(source).ok()?;
    let list = fields
        .get("data")
        .filter(|v| truthy(v))
        .or_else(|| fields.get("models"))?
        .get();
    if !list.starts_with('[') {
        return None;
    }
    let start = (list.as_ptr() as usize).checked_sub(bytes.as_ptr() as usize)?;
    let end = start.checked_add(list.len())?;
    if end > bytes.len() {
        return None;
    }
    let partial = [
        "has_more",
        "hasMore",
        "next_page",
        "next_cursor",
        "nextPageToken",
        "next",
    ]
    .iter()
    .any(|key| fields.get(*key).is_some_and(truthy));
    // High bit marks a partial page. The remaining fields are byte offsets, end exclusive.
    Some(((partial as u64) << 63) | ((start as u64) << 32) | end as u64)
}

/// # Safety
/// Caller provides a readable, immutable buffer of len bytes for this call only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_compatible_page_v1(ptr: *const u8, len: u64) -> u64 {
    if ptr.is_null() || len == 0 || len > i32::MAX as u64 {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the non-null borrowed slice is valid for this synchronous call.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        locate(bytes).unwrap_or(0)
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offsets_include_bom_and_multibyte_prefix() {
        let bytes =
            "\u{feff}{\"name\":\"模型\",\"data\":[1,2],\"models\":[],\"has_more\":true}".as_bytes();
        // SAFETY: bytes is a live static slice.
        let result = unsafe { pg_compatible_page_v1(bytes.as_ptr(), bytes.len() as u64) };
        assert_eq!(result >> 63, 1);
        assert_eq!(
            &bytes[((result >> 32) & 0x7fff_ffff) as usize..result as u32 as usize],
            b"[1,2]"
        );
    }
    #[test]
    fn envelope_precedence_and_invalid_lists() {
        for raw in [
            r#"{"data":false,"models":[]}"#,
            r#"{"data":null,"models":[]}"#,
            r#"{"data":[],"next":null}"#,
        ] {
            assert_eq!(locate(raw.as_bytes()).unwrap() >> 63, 0);
        }
        for raw in ["[]", "{}", r#"{"data":{},"models":[]}"#, r#"{"models":[}"#] {
            assert_eq!(locate(raw.as_bytes()), None);
        }
    }
}
