use super::reply;
use serde_json::{Value, json};

#[test]
fn malformed_frame_does_not_echo_input() {
    let error = reply(r#"{"id":2,"rows":"private"}"#).unwrap_err();
    assert_eq!(error.to_string(), "Invalid compatible discovery frame");
}

#[test]
fn manual_entries_are_independent_of_selected_ids() {
    let frame = json!({
        "id":8, "detect":false,
        "rows":[{"key":1,"units":8},null,{"key":2,"units":3},{"key":1,"units":8}],
        "selected":[1], "manual":[1,2,2,3]
    });
    let text = reply(&frame.to_string()).unwrap();
    assert_eq!(text, "C8 {\"rows\":[0,3],\"manual\":[1,3]}\n");
}

#[test]
fn compatible_parity() {
    let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/compatible.json"));
    let cases: Vec<Value> = serde_json::from_slice(bytes).unwrap();
    assert_eq!(cases.len(), 85);
    for (i, case) in cases.into_iter().enumerate() {
        let mut input = case["input"].clone();
        input["id"] = json!(i);
        let line = reply(&input.to_string()).unwrap();
        let prefix = format!("C{i} ");
        let result: Value =
            serde_json::from_str(line.strip_prefix(prefix.as_str()).unwrap()).unwrap();
        assert_eq!(result, case["expected"], "case {i}");
    }
}

#[test]
fn discovery_frames_preserve_metadata_positions_and_deduplicate_picker_ids() {
    for (detect, rows, manual) in [(false, vec![0,3], vec![0]), (true, vec![0,1], vec![])] {
        let frame = serde_json::json!({
            "id":12, "detect":detect, "selected":[1], "manual":[2,2],
            "rows":[{"key":1,"units":9},{"key":2,"units":9},null,{"key":1,"units":9}]
        });
        let result=super::reply(&frame.to_string()).unwrap();
        let data:serde_json::Value=serde_json::from_str(result.strip_prefix("C12 ").unwrap()).unwrap();
        assert_eq!(data,serde_json::json!({"rows":rows,"manual":manual}));
    }
    assert!(super::reply("null").is_err());
}
