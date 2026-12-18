use super::{Format, sse::Decoder};
use serde_json::{Value, json};

#[test]
#[ignore = "requires the compatibility Bun runtime"]
fn protocol_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/protocol-reference.test.ts"])
        .env("PG_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let data = std::fs::read(dir.path().join("protocol.json")).unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&data).unwrap();
    assert_eq!(cases.len(), 18);
    for case in cases {
        let path = case["path"].as_str().unwrap();
        let reply = Format::route(path)
            .unwrap()
            .convert(&case["chat"], case["model"].as_str().unwrap())
            .unwrap();
        assert_eq!(reply, case["expected"], "{path}");
    }
}

#[test]
fn split_every_byte_without_splitting_unicode_or_duplicating_done() {
    let data = concat!(
        ": hello\r\n\r\n",
        "data: {\"id\":\"chatcmpl-a\",\r\n",
        "data: \"choices\":[{\"delta\":{\"content\":\"🌊\"}}]}\r\n\r\n",
        "data: {\"choices\":[],\"usage\":{\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\ndata: [DONE]\n\n"
    )
    .as_bytes();
    for split in 0..=data.len() {
        let mut decoder = Decoder::default();
        let mut bytes = decoder.push("demo", &data[..split], false);
        bytes.extend(decoder.push("demo", &data[split..], true));
        let text = String::from_utf8(bytes).unwrap();
        let lines: Vec<_> = text
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .collect();
        assert_eq!(lines.len(), 3);
        let chunk: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(chunk["id"], "cmpl-a");
        assert_eq!(chunk["choices"][0]["text"], "🌊");
        assert_eq!(chunk["model"], "demo");
        let usage: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(usage["usage"]["completion_tokens"], 2);
        assert_eq!(lines[2], "[DONE]");
    }
}

#[test]
fn final_error_is_preserved_without_inventing_a_terminal_event() {
    let data = b"data: not-json\n\ndata: {\"error\":{\"message\":\"cut short\"}}";
    let out = Decoder::default().push("demo", data, true);
    assert_eq!(out, b"data: {\"error\":{\"message\":\"cut short\"}}\n\n");
}

#[test]
fn missing_tool_ids_and_invalid_arguments_are_handled() {
    let chat = json!({"choices":[{"message":{"tool_calls":[{"function":{"arguments":"bad"}}]},"finish_reason":"tool_calls"}]});
    let reply = Format::Anthropic.convert(&chat, "demo").unwrap();
    assert_eq!(reply["stop_reason"], "tool_use");
    assert_eq!(reply["content"][0]["input"], json!({}));
    assert!(
        reply["content"][0]["id"]
            .as_str()
            .unwrap()
            .starts_with("toolu_")
    );
    assert!(Format::route("/v1/chat/completions").is_none());
}
