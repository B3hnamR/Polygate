//! The worker normalizes CR/LF before relaying chat chunks. Hold bytes until
//! a complete data event so split UTF-8 code points survive network framing.
use super::{Format, completions::completion, transcript::Transcript};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Decoder {
    line: Vec<u8>,
    data: Vec<u8>,
    done: bool,
    transcript: Option<Transcript>,
}

impl Decoder {
    pub fn new(format: Format) -> Self {
        Self {
            transcript: Transcript::new(format),
            ..Self::default()
        }
    }

    // A broken worker connection is not a clean EOF, even after a finish reason.
    #[cfg(test)]
    pub fn disconnected(&mut self) -> Option<Vec<u8>> {
        self.transcript.as_ref()?;
        let mut out = Vec::new();
        if !self.done {
            super::events::failure(
                &mut out,
                &serde_json::json!({"message":"Gateway stream disconnected"}),
            );
            self.done = true;
        }
        Some(out)
    }

    pub fn push(&mut self, model: &str, bytes: &[u8], eof: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if self.done {
            return out;
        }
        if let Some(t) = &mut self.transcript {
            t.begin(model, &mut out);
        }
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.done {
                break;
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.line.pop();
                self.consume(model, &mut out);
            }
        }
        if eof && !self.done {
            if !self.line.is_empty() {
                self.consume(model, &mut out);
            }
            self.emit(model, &mut out);
            if !self.done
                && let Some(t) = &mut self.transcript
            {
                t.finish(model, false, &mut out);
                self.done = true;
            }
        }
        out
    }

    fn consume(&mut self, model: &str, out: &mut Vec<u8>) {
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        if self.line.is_empty() {
            self.emit(model, out);
        } else if let Some(payload) = self.line.strip_prefix(b"data:") {
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(payload.trim_ascii());
        }
        self.line.clear();
    }

    fn emit(&mut self, model: &str, out: &mut Vec<u8>) {
        if self.data.is_empty() {
            return;
        }
        if self.data == b"[DONE]" {
            self.done = true;
            if let Some(t) = &mut self.transcript {
                t.finish(model, true, out);
            } else {
                out.extend_from_slice(b"data: [DONE]\n\n");
            }
        } else if let Ok(chunk) = serde_json::from_slice::<Value>(&self.data) {
            if let Some(t) = &mut self.transcript {
                self.done = t.feed(&chunk, out);
                self.data.clear();
                return;
            }
            let item = if !chunk["error"].is_null() {
                Some(chunk)
            } else {
                completion(&chunk, model, true)
            };
            if let Some(value) = item {
                out.extend_from_slice(b"data: ");
                out.extend_from_slice(value.to_string().as_bytes());
                out.extend_from_slice(b"\n\n");
            }
        }
        self.data.clear();
    }
}
