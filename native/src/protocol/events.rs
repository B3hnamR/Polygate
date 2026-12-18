use serde_json::{Value, json};

pub(super) fn emit(out: &mut Vec<u8>, kind: &str, mut data: Value) {
    data["type"] = json!(kind);
    out.extend_from_slice(format!("event: {kind}\ndata: {data}\n\n").as_bytes());
}

pub(super) fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

pub(super) fn failure(out: &mut Vec<u8>, error: &Value) {
    let kind = error["type"].as_str().unwrap_or("api_error");
    let message = error["message"].as_str().unwrap_or("upstream stream error");
    emit(
        out,
        "error",
        json!({"error":{"type":kind,"message":message}}),
    );
}
