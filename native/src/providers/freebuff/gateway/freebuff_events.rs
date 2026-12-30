//! Incremental Freebuff web stream. Only completed event blocks are decoded as UTF-8.
use crate::providers::freebuff_stream::{block, finish};
use std::io::{self, Write};

const MAX_BLOCK: usize = 16 * 1024 * 1024;
const MAX_OUTPUT: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Events {
    pending: Vec<u8>,
    ids: Vec<String>,
    thread: Option<String>,
    upstream_error: Option<String>,
    output: String,
    received: bool,
    terminal: bool,
}

impl Events {
    fn emit(&mut self) -> io::Result<()> {
        // A sentinel after content ends the response even if the socket stays open.
        if self.received
            && self
                .pending
                .trim_ascii()
                .strip_prefix(b"data:")
                .is_some_and(|s| s.trim_ascii() == b"[DONE]")
        {
            self.pending.clear();
            finish(&mut self.output, !self.ids.is_empty());
            self.terminal = true;
            return Ok(());
        }
        let frame = block(&String::from_utf8_lossy(&self.pending), &mut self.ids);
        self.pending.clear();
        if self.output.len().saturating_add(frame.output.len()) > MAX_OUTPUT {
            return Err(io::Error::other("Freebuff stream output too large"));
        }
        self.received |= !frame.output.is_empty();
        if frame.thread.is_some() {
            self.thread = frame.thread;
        }
        self.upstream_error = frame.error;
        self.terminal = frame.done;
        self.output.push_str(&frame.output);
        Ok(())
    }

    pub(super) fn take(&mut self, eof: bool) -> io::Result<(String, bool)> {
        if eof && !self.pending.is_empty() {
            self.emit()?;
        }
        if eof && !self.terminal {
            if !self.received {
                return Err(io::Error::other("Freebuff returned no chat events."));
            }
            finish(&mut self.output, !self.ids.is_empty());
            self.terminal = true;
        }
        Ok((std::mem::take(&mut self.output), self.terminal))
    }
}

impl Write for Events {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Check each newline once. A split delimiter may start in the previous write.
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.terminal {
                break;
            }
            if self.pending.len().saturating_add(part.len()) > MAX_BLOCK {
                return Err(io::Error::other("Freebuff event exceeds 16 MiB"));
            }
            self.pending.extend_from_slice(part);
            if self.pending.ends_with(b"\n\n") || self.pending.ends_with(b"\r\n\r\n") {
                self.emit()?;
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_events_retain_thread_and_slots_until_terminal_error() {
        let mut events = Events::default();
        for line in [
            r#"{"type":"meta","threadId":"one"}"#,
            r#"{"type":"agent_tool","toolName":"read","toolCallId":"a"}"#,
            r#"{"type":"agent_tool","toolName":"read","toolCallId":"a"}"#,
        ] {
            write!(events, "data: {line}\n\n").unwrap();
            let (out, done) = events.take(false).unwrap();
            assert!(!done);
            if !out.is_empty() {
                assert!(out.contains(r#""index":0"#));
            }
            assert_eq!(events.thread.as_deref(), Some("one"));
            assert!(events.upstream_error.is_none());
        }
        events.write_all(b"data: {\"error\":\"stopped\"}\n\n").unwrap();
        let (output, done) = events.take(false).unwrap();
        assert!(done && output.contains("stopped") && !output.contains("[DONE]"));
        assert_eq!(events.ids, ["a"]);
        assert_eq!(events.thread.as_deref(), Some("one"));
        assert_eq!(events.upstream_error.as_deref(), Some("stopped"));
    }

    #[test]
    fn all_byte_splits_preserve_order_and_terminal_state() {
        let text = "data: {\"type\":\"delta\",\"text\":\"🌊\"}\r\n\r\ndata: {\"type\":\"agent_tool\",\"toolName\":\"read\"}\n\ndata: {\"type\":\"done\"}\n\ndata: {\"error\":\"trailing\"}\n\n";
        let bytes = text.as_bytes();
        for split in 0..=bytes.len() {
            let mut events = Events::default();
            events.write_all(&bytes[..split]).unwrap();
            let (mut output, _) = events.take(false).unwrap();
            events.write_all(&bytes[split..]).unwrap();
            let (tail, end) = events.take(true).unwrap();
            output.push_str(&tail);
            assert!(
                end && output.contains("🌊") && output.contains("\"finish_reason\":\"tool_calls\"")
            );
            assert!(!output.contains("trailing"));
            assert_eq!(output.matches("[DONE]").count(), 1);
        }
    }

    #[test]
    fn clean_eof_is_distinct_from_error_and_empty_chat() {
        for raw in [
            "",
            "data: invalid\n\n",
            "data: {\"type\":\"title\",\"threadId\":\"a\"}",
        ] {
            let mut events = Events::default();
            events.write_all(raw.as_bytes()).unwrap();
            assert!(events.take(true).is_err());
        }
        let mut events = Events::default();
        events
            .write_all(br#"data: {"type":"delta","text":"ok"}"#)
            .unwrap();
        let (output, end) = events.take(true).unwrap();
        assert!(end && output.contains("[DONE]"));
        let mut events = Events::default();
        events.write_all(br#"data: {"error":"refused"}"#).unwrap();
        let (output, end) = events.take(true).unwrap();
        assert!(end && output.contains("refused") && !output.contains("[DONE]"));
    }
}
