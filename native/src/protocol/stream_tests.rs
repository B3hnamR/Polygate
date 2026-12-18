use super::{Format, sse::Decoder};
use serde_json::{Value, json};
use std::collections::BTreeMap;

// Compare every event, including stable references between generated IDs.
// Only creation time and fresh random identifiers vary between runs.
fn normalize(v: &mut Value, ids: &mut BTreeMap<String, usize>) {
    match v {
        Value::Array(values) => {
            for x in values {
                normalize(x, ids);
            }
        }
        Value::Object(map) => {
            for (key, value) in map {
                if key == "created_at" {
                    assert!(value.as_u64().unwrap() > 0);
                    *value = json!(0);
                } else if matches!(key.as_str(), "id" | "item_id") {
                    let raw = value.as_str().unwrap();
                    let Some(prefix) = ["msg_resp_", "msg_", "fc_", "resp_", "toolu_"]
                        .into_iter()
                        .find(|p| raw.starts_with(*p))
                    else {
                        continue;
                    };
                    let suffix = raw.strip_prefix(prefix).unwrap();
                    assert!(suffix.bytes().all(|c| c.is_ascii_hexdigit()));
                    assert_eq!(
                        suffix.len(),
                        if matches!(prefix, "fc_" | "toolu_") {
                            16
                        } else {
                            24
                        }
                    );
                    let next = ids.len();
                    let n = ids.entry(suffix.to_owned()).or_insert(next);
                    *value = json!(format!("{prefix}{n}"));
                } else {
                    normalize(value, ids);
                }
            }
        }
        _ => {}
    }
}

fn events(text: &str) -> Vec<Value> {
    let mut ids = BTreeMap::new();
    text.split("\n\n")
        .filter(|block| !block.is_empty())
        .map(|block| {
            if block == "data: [DONE]" {
                return json!("done");
            }
            let (kind, payload) = block.split_once("\ndata: ").unwrap();
            let mut data: Value = serde_json::from_str(payload).unwrap();
            assert_eq!(
                kind.strip_prefix("event: ").unwrap(),
                data["type"].as_str().unwrap()
            );
            normalize(&mut data, &mut ids);
            data
        })
        .collect()
}

#[test]
#[ignore = "requires the compatibility Bun runtime"]
fn stream_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/stream-reference.test.ts"])
        .env("PG_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(dir.path().join("streams.json")).unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(cases.len(), 16);
    for (i, case) in cases.iter().enumerate() {
        let format = Format::route(case["path"].as_str().unwrap()).unwrap();
        let input = case["input"].as_str().unwrap().as_bytes();
        let expected = events(case["expected"].as_str().unwrap());
        for width in [1, 7, usize::MAX] {
            let mut d = Decoder::new(format);
            let mut out = d.push("demo/a", &[], false);
            for chunk in input.chunks(width) {
                out.extend(d.push("demo/a", chunk, false));
            }
            out.extend(d.push("demo/a", &[], true));
            assert_eq!(
                events(std::str::from_utf8(&out).unwrap()),
                expected,
                "case {i} width {width}"
            );
        }
    }
}

#[test]
fn truncated_stream_never_claims_success() {
    for format in [Format::Anthropic, Format::Responses] {
        let mut decoder = Decoder::new(format);
        let bytes = decoder.push(
            "model",
            b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            true,
        );
        let transcript = events(std::str::from_utf8(&bytes).unwrap());
        assert_eq!(transcript.last().unwrap()["type"], "error");
        assert!(decoder.push("model", b"data: [DONE]\n\n", true).is_empty());
    }
}
