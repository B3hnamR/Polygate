use super::*;

fn frame(state: &mut Value, mode: &str, data: Value) -> Value {
    let request = json!({"state":state,"head":{"model":"demo"},"mode":mode,"data":data});
    let result: Value =
        serde_json::from_slice(&convert(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap();
    *state = result["state"].clone();
    result
}

#[test]
fn continues_tools_by_item_id_then_finishes_once() {
    let mut state = json!({});
    for id in ["one", "two"] {
        let r = frame(
            &mut state,
            "event",
            json!({"type":"response.output_item.added","item":{"type":"function_call","id":id,"name":"f"}}),
        );
        assert_eq!(r["done"], false);
    }
    let r = frame(
        &mut state,
        "event",
        json!({"type":"response.function_call_arguments.delta","item_id":"two","delta":"{}"}),
    );
    assert_eq!(
        r["chunks"][0]["choices"][0]["delta"]["tool_calls"][0]["index"],
        1
    );
    let r = frame(
        &mut state,
        "event",
        json!({"type":"response.completed","response":{"usage":{"input_tokens":2,"output_tokens":3}}}),
    );
    assert_eq!(r["chunks"][0]["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(r["chunks"][1]["usage"]["total_tokens"].as_f64(), Some(5.));
    assert_eq!(r["done"], true);
    assert_eq!(frame(&mut state, "done", Value::Null)["done"], false);
}

#[test]
fn failed_stream_does_not_invent_a_success() {
    let mut state = json!({});
    let r = frame(
        &mut state,
        "event",
        json!({"type":"response.failed","response":{"error":{"message":"bad input"}}}),
    );
    assert_eq!(r["chunks"][0]["error"]["message"], "bad input");
    let end = frame(&mut state, "done", Value::Null);
    assert_eq!(end["done"], false);
    assert_eq!(end["chunks"], json!([]));
}

#[test]
fn json_text_fallback_is_a_single_completed_answer() {
    let r = frame(&mut json!({}), "json", json!({"output_text":"🌊"}));
    assert_eq!(r["chunks"][0]["choices"][0]["delta"]["content"], "🌊");
    assert_eq!(r["chunks"][1]["choices"][0]["finish_reason"], "stop");
}
