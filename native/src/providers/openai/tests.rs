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
#[ignore = "compares compatible discovery against standalone worker selections"]
fn compatible_parity() {
    let temp = tempfile::tempdir().unwrap();
    let result = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/compatible-reference.test.ts"])
        .env("PG_PARITY_DIR", temp.path())
        .status()
        .unwrap();
    assert!(result.success());
    let bytes = std::fs::read(temp.path().join("compatible.json")).unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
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
