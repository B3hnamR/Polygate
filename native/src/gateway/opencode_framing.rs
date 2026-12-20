//! OpenCode Free outbound framing helpers ported from `vendor/bridge/server.js`.
//! Covers W3C trace headers (`b3` / `traceparent`), v2 session IDs, gzip POST bodies,
//! git-remote normalization, SSE error extraction, and Responses finish-reason mapping.
#![allow(dead_code)]
use flate2::{Compression, write::GzEncoder};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;
use std::fmt::Write as _;
use std::io::Write as _;

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").expect("writing to string");
    }
    out
}

/// Generates a fresh W3C trace context (`b3` and `traceparent`) shaped like the CLI's.
pub fn build_trace_headers() -> (String, String) {
    let rng = SystemRandom::new();
    let mut trace = [0u8; 16];
    let mut span = [0u8; 8];
    let mut parent = [0u8; 8];
    let _ = rng.fill(&mut trace);
    let _ = rng.fill(&mut span);
    let _ = rng.fill(&mut parent);
    let trace_id = hex_lower(&trace);
    let span_id = hex_lower(&span);
    let parent_id = hex_lower(&parent);
    (
        format!("{trace_id}-{span_id}-1-{parent_id}"),
        format!("00-{trace_id}-{span_id}-01"),
    )
}

/// Generates a v2-gate-compliant session ID (`ses_` + 26 hex chars = 30 chars total).
pub fn generate_session_id() -> String {
    let mut raw = [0u8; 13];
    let _ = SystemRandom::new().fill(&mut raw);
    format!("ses_{}", hex_lower(&raw))
}

/// Compresses a UTF-8 JSON POST body with gzip matching `zlib.gzipSync`.
pub fn gzip_body(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw)?;
    encoder.finish()
}

/// Normalizes a git remote URL for CLI-compatible `x-opencode-project` hashing.
pub fn normalize_git_remote(remote: &str) -> String {
    let trimmed = remote.trim();
    let no_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let no_scp = if let Some(rest) = no_scheme.strip_prefix("git@") {
        if let Some((host, path)) = rest.split_once(':') {
            format!("{host}/{path}")
        } else {
            rest.to_owned()
        }
    } else {
        no_scheme.to_owned()
    };
    let trimmed = no_scp.trim_end_matches('/');
    trimmed.strip_suffix(".git").unwrap_or(trimmed).to_owned()
}

/// Extracts an in-stream error message from an SSE event payload, if present.
pub fn extract_stream_error(event: &Value) -> Option<String> {
    let err = event.get("error")?;
    if err.is_null() {
        return None;
    }
    if let Some(s) = err.as_str() {
        return if s.is_empty() {
            None
        } else {
            Some(s.to_owned())
        };
    }
    if let Some(msg) = err.get("message").and_then(Value::as_str)
        && !msg.is_empty()
    {
        return Some(msg.to_owned());
    }
    if let Some(kind) = err.get("type").and_then(Value::as_str)
        && !kind.is_empty()
    {
        return Some(kind.to_owned());
    }
    serde_json::to_string(err).ok()
}

/// Maps a Responses API terminal event to an OpenAI `finish_reason`.
pub fn extract_responses_finish_reason(event: &Value, has_tool_calls: bool) -> &'static str {
    let ev_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    let status = event
        .get("response")
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let reason = event
        .get("response")
        .and_then(|r| r.get("incomplete_details"))
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if ev_type == "response.incomplete" || status == "incomplete" {
        return if reason == "content_filter" {
            "content_filter"
        } else {
            "length"
        };
    }
    if has_tool_calls { "tool_calls" } else { "stop" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use serde_json::json;
    use std::io::Read as _;

    #[test]
    fn trace_and_session_ids_match_v2_shapes() {
        let (b3, tp) = build_trace_headers();
        let b3_parts: Vec<&str> = b3.split('-').collect();
        let tp_parts: Vec<&str> = tp.split('-').collect();
        assert_eq!(b3_parts.len(), 4);
        assert_eq!(b3_parts[0].len(), 32);
        assert_eq!(b3_parts[1].len(), 16);
        assert_eq!(b3_parts[2], "1");
        assert_eq!(b3_parts[3].len(), 16);
        assert_eq!(tp_parts, ["00", b3_parts[0], b3_parts[1], "01"]);

        let sid = generate_session_id();
        assert!(sid.starts_with("ses_"));
        assert_eq!(sid.len(), 30);
    }

    #[test]
    fn gzip_roundtrip_remote_norm_and_event_helpers() {
        let raw = br#"{"model":"glm-5.3-flash","stream":true}"#;
        let zipped = gzip_body(raw).unwrap();
        let mut out = Vec::new();
        GzDecoder::new(zipped.as_slice())
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!(out, raw);

        assert_eq!(
            normalize_git_remote("https://github.com/org/repo.git/"),
            "github.com/org/repo"
        );
        assert_eq!(
            normalize_git_remote("git@github.com:org/repo.git"),
            "github.com/org/repo"
        );

        assert_eq!(
            extract_stream_error(&json!({"error": "boom"})),
            Some("boom".into())
        );
        assert_eq!(
            extract_stream_error(&json!({"error": {"message": "503", "type": "server_error"}})),
            Some("503".into())
        );
        assert_eq!(extract_stream_error(&json!({"error": null})), None);

        assert_eq!(
            extract_responses_finish_reason(
                &json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "content_filter"}}}),
                false
            ),
            "content_filter"
        );
        assert_eq!(
            extract_responses_finish_reason(&json!({"response": {"status": "incomplete"}}), true),
            "length"
        );
        assert_eq!(
            extract_responses_finish_reason(&json!({}), true),
            "tool_calls"
        );
        assert_eq!(extract_responses_finish_reason(&json!({}), false), "stop");
    }
}
