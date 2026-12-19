use super::*;

fn step(state: &mut Value, event: Value) -> Value {
    let request =
        json!({"state":state,"model":"demo","created":9,"event":event,"includeUsage":true});
    let reply: Value =
        serde_json::from_slice(&normalize(&serde_json::to_vec(&request).unwrap()).unwrap())
            .unwrap();
    *state = reply["state"].clone();
    reply
}

#[test]
fn usage_preserves_cached_and_missing_counters() {
    let mut state = json!({"id":"fallback"});
    let start = step(
        &mut state,
        json!({"type":"message_start","message":{"id":"a","usage":{"input_tokens":5,"cache_read_input_tokens":3}}}),
    );
    assert_eq!(start["chunk"]["id"], "chatcmpl-a");
    let end = step(
        &mut state,
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4}}),
    );
    assert_eq!(end["chunk"]["choices"][0]["finish_reason"], "tool_calls");
    let stop = step(&mut state, json!({"type":"message_stop"}));
    assert_eq!(stop["chunk"]["usage"]["total_tokens"].as_f64(), Some(12.));
    let mut partial = json!({"id":"b"});
    step(
        &mut partial,
        json!({"type":"message_delta","usage":{"output_tokens":4}}),
    );
    let stop = step(&mut partial, json!({"type":"message_stop"}));
    assert!(stop["chunk"]["usage"].get("total_tokens").is_none());
}

#[test]
fn empty_tools_finish_once_and_errors_keep_retryability() {
    let mut state = json!({"id":"a"});
    step(
        &mut state,
        json!({"type":"content_block_start","index":5,"content_block":{"type":"tool_use","id":"t","name":"read","input":{}}}),
    );
    let end = json!({"type":"content_block_stop","index":5});
    let stop = step(&mut state, end.clone());
    assert_eq!(
        stop["chunk"]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
        "{}"
    );
    assert!(step(&mut state, end)["chunk"].is_null());
    let failure = step(&mut state, json!({"error":{"code":1305,"message":"busy"}}));
    assert_eq!(failure["error"]["retryable"], true);
}
