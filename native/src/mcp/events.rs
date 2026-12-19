//! Decode complete event-stream blocks. The caller retains partial UTF-8 bytes.
use serde_json::{Value, json};

pub(super) fn event(block: &str) -> Value {
    let mut event = "message";
    let mut data = Vec::new();
    for line in block.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            event = value
                .trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push(value.strip_prefix(' ').unwrap_or(value));
        }
    }
    json!({"event":event,"data":data.join("\n")})
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_removes_one_leading_space() {
        let value = super::event("event: endpoint\r\ndata:  one\r\n: keepalive\r\ndata:two");
        assert_eq!(value["event"], "endpoint");
        assert_eq!(value["data"], " one\ntwo");
    }
}
