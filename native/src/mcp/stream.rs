//! Per-connection UTF-8 framing for SSE and newline-delimited local server output.
//! Partial bytes remain in Rust until a delimiter arrives.
use super::events::event;
use serde_json::Value;

pub(super) struct Decoder {
    sse: bool,
    first: bool,
    line: Vec<u8>,
    block: String,
    pub output: Vec<u8>,
}
const MAX_FRAME: usize = 64 * 1024 * 1024;

impl Decoder {
    pub fn new(sse: bool) -> Self {
        Self {
            sse,
            first: true,
            line: Vec::new(),
            block: String::new(),
            output: Vec::new(),
        }
    }
    fn flush(&mut self, frames: &mut Vec<Value>) {
        if !self.block.is_empty() {
            self.block.pop();
            frames.push(event(&self.block));
            self.block.clear();
        }
    }

    fn complete(&mut self, frames: &mut Vec<Value>) {
        let text = String::from_utf8_lossy(&self.line);
        if self.sse {
            let text = if self.first {
                text.strip_prefix('\u{feff}').unwrap_or(&text)
            } else {
                &text
            };
            self.first = false;
            if text.is_empty() {
                self.flush(frames);
            } else {
                self.block.push_str(text);
                self.block.push('\n');
            }
        } else {
            let trimmed = text
                .trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
            if !trimmed.is_empty() {
                frames.push(Value::String(trimmed.into()));
            }
        }
        self.line.clear();
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Option<i32> {
        if !self.output.is_empty() {
            return None;
        }
        let mut frames = Vec::new();
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.line.len() + self.block.len() + part.len() > MAX_FRAME {
                return None;
            }
            self.line.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                self.line.pop();
                if self.line.last() == Some(&b'\r') {
                    self.line.pop();
                }
                self.complete(&mut frames);
            }
        }
        if frames.is_empty() {
            return Some(0);
        }
        self.output = serde_json::to_vec(&frames).ok()?;
        i32::try_from(self.output.len()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_at_every_byte_boundary() {
        for (sse, source, expected) in [
            (
                true,
                "\u{feff}event: endpoint\r\ndata: /工具\r\n\r\ndata: a\ndata:b\n\nunfinished",
                json!([{"event":"endpoint","data":"/工具"},{"event":"message","data":"a\nb"}]),
            ),
            (
                false,
                " \n hello 工具 \r\n{\"n\":1}\nunfinished",
                json!(["hello 工具", "{\"n\":1}"]),
            ),
        ] {
            for split in 0..=source.len() {
                let mut d = Decoder::new(sse);
                let mut frames = Vec::<Value>::new();
                let (a, b) = source.as_bytes().split_at(split);
                for chunk in [a, b] {
                    if d.feed(chunk).unwrap() > 0 {
                        frames.extend(serde_json::from_slice::<Vec<Value>>(&d.output).unwrap());
                        d.output.clear();
                    }
                }
                assert_eq!(json!(frames), expected);
            }
        }
    }
}
