use serde_json::Value;

pub(super) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        _ => true,
    }
}

/// # Safety
/// Caller retains separate readable input and writable output buffers during
/// this call. A negative result requests that absolute buffer size.
#[unsafe(no_mangle)]
pub(super) unsafe fn transform(
    normalize: fn(&[u8]) -> Option<Vec<u8>>,
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    if input.is_null()
        || out.is_null()
        || len == 0
        || len > i32::MAX as u64
        || capacity > i32::MAX as u64
    {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: bounded by the lengths and the caller's lifetime contract.
        let source = unsafe { std::slice::from_raw_parts(input, len as usize) };
        let Some(result) = normalize(source) else {
            return 0;
        };
        let Ok(size) = i32::try_from(result.len()) else {
            return 0;
        };
        if result.len() > capacity as usize {
            return -size;
        }
        // SAFETY: result is owned here and fits the caller's output buffer.
        unsafe {
            std::ptr::copy_nonoverlapping(result.as_ptr(), out, result.len());
        }
        size
    })
    .unwrap_or(0)
}
