//! Parse authenticated requests once and keep IDs and tool arguments byte-exact.
//! The decoder has no access to the session registry or tool execution.
use serde::Deserializer;
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{json, value::RawValue};
use std::fmt;

const LIMIT: usize = 100;
const MAX_BODY: usize = 4 * 1024 * 1024;

struct Method;
impl<'de> Visitor<'de> for Method {
    type Value = &'static str;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let (mut version, mut method, mut identified, mut notification) =
            (false, None, false, true);
        // Keep only the last occurrence, matching JSON.parse on duplicate fields.
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "jsonrpc" => {
                    version = serde_json::from_str::<String>(map.next_value::<&RawValue>()?.get())
                        .ok()
                        .as_deref()
                        == Some("2.0")
                }
                "method" => {
                    method =
                        serde_json::from_str::<String>(map.next_value::<&RawValue>()?.get()).ok()
                }
                "id" => {
                    identified = true;
                    notification = map.next_value::<&RawValue>()?.get() == "null";
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(if !version || method.is_none() {
            if identified { "invalid" } else { "skip" }
        } else if notification {
            "skip"
        } else {
            match method.as_deref() {
                Some("initialize") => "initialize",
                Some("ping") => "ping",
                Some("tools/list") => "tools/list",
                Some("tools/call") => "tools/call",
                _ => "unsupported",
            }
        })
    }
}

struct Batch;
impl<'de> Visitor<'de> for Batch {
    type Value = Vec<&'de RawValue>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC batch")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut rows = Vec::new();
        while let Some(row) = seq.next_element::<&RawValue>()? {
            rows.push(row);
            if rows.len() > LIMIT {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                break;
            }
        }
        Ok(rows)
    }
}

fn parse(input: &str) -> Result<Vec<u8>, serde_json::Error> {
    let mut parser = serde_json::Deserializer::from_str(input);
    let batch = input
        .trim_start_matches([' ', '\t', '\n', '\r'])
        .starts_with('[');
    let rows = if batch {
        parser.deserialize_seq(Batch)?
    } else {
        let row: &RawValue = serde_json::from_str(input)?;
        if !row.get().starts_with('{') {
            return serde_json::to_vec(&json!({"error":-32700}));
        }
        vec![row]
    };
    if batch {
        parser.end()?;
    }
    if !(1..=LIMIT).contains(&rows.len()) {
        return serde_json::to_vec(&json!({"error":-32600}));
    }
    let mut actions = Vec::new();
    for row in rows {
        if !row.get().starts_with('{') {
            continue;
        }
        let action = serde_json::Deserializer::from_str(row.get()).deserialize_map(Method)?;
        if action != "skip" {
            actions.push((action, row));
        }
    }
    serde_json::to_vec(&(batch, actions))
}

fn decode(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() > MAX_BODY {
        return None;
    }
    Some(parse(&String::from_utf8_lossy(input)).unwrap_or_else(|_| br#"{"error":-32700}"#.to_vec()))
}

/// # Safety
/// Caller owns separate input and output buffers throughout this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mcp_decode_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(decode, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_raw_arguments_and_ignore_notifications() {
        let call = r#"{"id":0,"method":"ping","method":"tools/call","jsonrpc":"2.0","params":{"arguments":{"n":9007199254740993,"text":"\u0061"}}}"#;
        let batch = format!(
            r#"[null,{{"id":null,"method":"tools/call","jsonrpc":"2.0"}},{call},{{"id":1}}]"#
        );
        assert_eq!(
            parse(&batch).unwrap(),
            format!(r#"[true,[["tools/call",{call}],["invalid",{{"id":1}}]]]"#).into_bytes()
        );
    }
    #[test]
    fn validate_even_the_discarded_tail() {
        let rows = vec!["null"; 101].join(",");
        assert_eq!(
            decode(format!("[{rows}]").as_bytes()).unwrap(),
            br#"{"error":-32600}"#.to_vec()
        );
        for body in [
            format!("[{rows},]"),
            "[] true".into(),
            "null".into(),
            "{".into(),
        ] {
            assert_eq!(
                decode(body.as_bytes()).unwrap(),
                br#"{"error":-32700}"#.to_vec()
            );
        }
        assert!(decode(&vec![b' '; MAX_BODY + 1]).is_none());
    }
}
