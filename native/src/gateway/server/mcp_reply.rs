//! Finish at the matching response, even if a server keeps its event stream open.
use futures_util::{Stream, StreamExt};
use serde_json::Value;

#[path = "../../mcp/events.rs"]
mod events;
#[path = "../../mcp/stream.rs"]
mod stream;

fn matching(value: Value, id: &Value) -> Option<Value> {
    let reply = |v: &Value| {
        v.get("id") == Some(id) && (v.get("result").is_some() || v.get("error").is_some())
    };
    match value {
        Value::Array(rows) => rows.into_iter().find(reply),
        v => reply(&v).then_some(v),
    }
}

pub(super) async fn read<B: AsRef<[u8]>, E: std::fmt::Display>(
    mut chunks: impl Stream<Item = Result<B, E>> + Unpin,
    sse: bool,
    id: &Value,
) -> Result<Value, String> {
    let mut decoder = stream::Decoder::new(true);
    let mut json = Vec::new();
    let mut events = sse;
    loop {
        let next = chunks.next().await.transpose().map_err(|e| e.to_string())?;
        let Some(ref bytes) = next else {
            if !events {
                if json.iter().all(u8::is_ascii_whitespace) {
                    return Ok(serde_json::json!({}));
                }
                let value = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
                return matching(value, id).ok_or_else(|| "MCP response ID mismatch".into());
            }
            return frame(&mut decoder, b"\n\n", id)?
                .ok_or_else(|| "Missing MCP event response".into());
        };
        if events {
            if let Some(reply) = frame(&mut decoder, bytes.as_ref(), id)? {
                return Ok(reply);
            }
        } else {
            if json.len() + bytes.as_ref().len() > 64 * 1024 * 1024 {
                return Err("MCP reply too large".into());
            }
            json.extend_from_slice(bytes.as_ref());
            if json
                .iter()
                .skip_while(|b| b.is_ascii_whitespace())
                .take(5)
                .copied()
                .eq(b"data:".iter().copied())
            {
                events = true;
                if let Some(reply) = frame(&mut decoder, &json, id)? {
                    return Ok(reply);
                }
                json.clear();
            }
        }
    }
}

fn frame(decoder: &mut stream::Decoder, bytes: &[u8], id: &Value) -> Result<Option<Value>, String> {
    let size = decoder.feed(bytes).ok_or("MCP event too large")?;
    if size == 0 {
        return Ok(None);
    }
    let frames: Vec<Value> = serde_json::from_slice(&decoder.output).map_err(|e| e.to_string())?;
    decoder.output.clear();
    for frame in frames {
        if let Some(data) = frame["data"].as_str()
            && let Ok(v) = serde_json::from_str(data)
            && let Some(reply) = matching(v, id)
        {
            return Ok(Some(reply));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn split_events_stop_on_matching_unicode_answer_and_drop_source() {
        let source = "data: {\"id\":9,\"result\":\"🌊\"}\r\n\r\ndata: {\"id\":1,\r\ndata: \"result\":\"你好 🌍\"}\r\n\r\n";
        for sse in [true, false] {
            let guard = std::sync::Arc::new(());
            let held = guard.clone();
            let pending = futures_util::stream::pending().inspect(move |_| {
                let _ = &held;
            });
            let chunks = futures_util::stream::iter(source.bytes().map(|b| Ok::<_, String>([b])))
                .chain(pending);
            let reply = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                read(chunks, sse, &json!(1)),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(reply["result"], "你好 🌍");
            assert_eq!(std::sync::Arc::strong_count(&guard), 1);
        }
        let other = futures_util::stream::iter([Ok::<_, String>(br#"{"id":2,"result":true}"#)]);
        assert!(read(other, false, &json!(1)).await.is_err());
    }
}
