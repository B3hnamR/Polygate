//! Inspect only documented error fields. Retain the raw usage evidence for
//! accounting, without copying echoed prompts or unrelated fields into a retry.
use super::compatible_refusal::classify;
use serde::Serialize;
use serde_json::value::RawValue;
use std::collections::HashMap;

type Fields<'a> = HashMap<String, &'a RawValue>;

#[derive(Serialize)]
pub(super) struct Decision<'a> {
    pub(super) ceiling: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<&'a RawValue>,
}

fn present<'a>(fields: &Fields<'a>, key: &str) -> Option<&'a RawValue> {
    fields.get(key).copied().filter(|v| v.get() != "null")
}

fn string(raw: &RawValue) -> Option<String> {
    serde_json::from_str(raw.get()).ok()
}

pub(super) fn inspect(text: &str) -> Decision<'_> {
    let Ok(payload) = serde_json::from_str::<&RawValue>(text) else {
        let first = text
            .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .chars()
            .next();
        let ceiling = if matches!(first, Some('{' | '[')) {
            -1
        } else {
            classify(text)
        };
        return Decision {
            ceiling,
            usage: None,
        };
    };
    let top: Fields<'_> = serde_json::from_str(payload.get()).unwrap_or_default();
    let error = present(&top, "error").unwrap_or(payload);
    let nested: Fields<'_> = serde_json::from_str(error.get()).unwrap_or_default();
    let usage = present(&top, "usage").or_else(|| nested.get("usage").copied());
    let message = string(error).or_else(|| {
        present(&nested, "message")
            .or_else(|| present(&nested, "detail"))
            .and_then(string)
    });
    let ceiling = match message {
        Some(message) => {
            let param = present(&nested, "param")
                .and_then(string)
                .unwrap_or_default();
            let code = present(&nested, "code")
                .and_then(string)
                .unwrap_or_default()
                .replace('_', " ");
            classify(&format!("{param} {code} {message}"))
        }
        None => -1,
    };
    Decision { ceiling, usage }
}

/// # Safety
/// Caller owns disjoint live input and writable output for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_compatible_error_v1(
    input: *const u8,
    len: u64,
    output: *mut u8,
    capacity: u64,
) -> u32 {
    if input.is_null()
        || output.is_null()
        || len == 0
        || capacity == 0
        || len > i32::MAX as u64
        || capacity > i32::MAX as u64
    {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the caller keeps the two buffers separate and valid.
        let (bytes, out) = unsafe {
            (
                std::slice::from_raw_parts(input, len as usize),
                std::slice::from_raw_parts_mut(output, capacity as usize),
            )
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            return 0;
        };
        let mut writer = std::io::Cursor::new(out);
        if serde_json::to_writer(&mut writer, &inspect(text)).is_err() {
            return 0;
        }
        writer.position() as u32
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_error_message_can_trigger_retry() {
        let text = r#"{"error":{"detail":"maximum is 8192","param":"max_tokens","usage":{"n":3}},"usage":{"n":2}}"#;
        let reply = inspect(text);
        assert_eq!(reply.ceiling, 8192);
        assert_eq!(reply.usage.unwrap().get(), r#"{"n":2}"#);
        for input in [
            r#"{"request":"max_tokens too high"}"#,
            r#"{"error":"max_tokens too high"#,
            r#"["max_tokens too high"]"#,
        ] {
            assert_eq!(inspect(input).ceiling, -1);
        }
        assert_eq!(inspect("max_tokens too high").ceiling, 0);
    }
}
