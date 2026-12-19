//! In-process compatible request conversion. Keep nested JSON verbatim, including
//! tool arguments and numeric values, and retain the original top-level order.
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serializer};
use serde_json::value::RawValue;
use std::fmt;

struct Fields<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Fields<'de> {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Fields<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("chat object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    fields.push(entry);
                }
                Ok(Fields(fields))
            }
        }
        input.deserialize_map(Object)
    }
}

fn encode(input: &[u8], output: &mut [u8]) -> serde_json::Result<usize> {
    let (model, Fields(fields)): (String, Fields<'_>) = serde_json::from_slice(input)?;
    let mut buffer = std::io::Cursor::new(output);
    let mut json = serde_json::Serializer::new(&mut buffer);
    let mut map = json.serialize_map(None)?;
    let (mut named, mut streaming) = (false, false);
    for (key, value) in fields {
        match key.as_str() {
            "model" => {
                if !named {
                    map.serialize_entry("model", &model)?;
                }
                named = true;
            }
            "stream" => {
                if !streaming {
                    map.serialize_entry("stream", &true)?;
                }
                streaming = true;
            }
            _ => map.serialize_entry(&key, value)?,
        }
    }
    if !named {
        map.serialize_entry("model", &model)?;
    }
    if !streaming {
        map.serialize_entry("stream", &true)?;
    }
    map.end()?;
    Ok(buffer.position() as usize)
}

/// # Safety
/// Caller owns separate, non-overlapping input and writable output buffers
/// of the given lengths for this synchronous call. No pointers are retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_compatible_chat_v1(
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
        // SAFETY: lengths are bounded and the caller guarantees disjoint buffers.
        let (source, target) = unsafe {
            (
                std::slice::from_raw_parts(input, len as usize),
                std::slice::from_raw_parts_mut(output, capacity as usize),
            )
        };
        encode(source, target).unwrap_or(0) as u32
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overrides_only_top_level_fields() {
        let input=br#"["upstream",{"stream":false,"tools":[{"model":"nested","n":1.2300}],"model":"alias"}]"#;
        let mut output = [0; 160];
        let n = encode(input, &mut output).unwrap();
        assert_eq!(
            &output[..n],
            br#"{"stream":true,"tools":[{"model":"nested","n":1.2300}],"model":"upstream"}"#
        );
    }
    #[test]
    fn bounded_and_fail_closed() {
        let mut output = [0; 16];
        for input in [r#"["m",{}]"#, r#"["m",false]"#, r#"[null,{}]"#, "broken"] {
            // SAFETY: both buffers remain live and are disjoint.
            let result = unsafe {
                pg_compatible_chat_v1(
                    input.as_ptr(),
                    input.len() as u64,
                    output.as_mut_ptr(),
                    output.len() as u64,
                )
            };
            assert_eq!(result, 0);
        }
    }
}
