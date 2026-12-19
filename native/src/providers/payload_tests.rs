use super::*;
fn convert(request: Value) -> Result<Value, &'static str> {
    prepare(serde_json::from_value(request).unwrap())
}

#[test]
fn shared_output_clamp_respects_provider_precedence() {
    let chat = json!({"max_tokens":20,"max_completion_tokens":80});
    let buddy =
        convert(json!({"kind":"workbuddy","model":"cn:a:b","chat":chat,"maxOutput":50})).unwrap();
    assert_eq!(buddy["model"], "a:b");
    assert_eq!(buddy["max_tokens"].as_f64(), Some(50.));
    assert!(buddy.get("max_completion_tokens").is_none());
    let qwen = convert(json!({"kind":"qwenwork","model":"a","chat":chat,"maxOutput":50})).unwrap();
    assert_eq!(qwen["max_tokens"], 20);
    assert_eq!(qwen["stream_options"]["include_usage"], true);
}

#[test]
fn messages_merge_text_images_and_tool_results() {
    let chat = json!({"messages":[
        {"role":"developer","content":"safe"},
        {"role":"assistant","tool_calls":[{"id":"a","function":{"name":"f","arguments":"[1,2]"}}]},
        {"role":"tool","tool_call_id":"a","content":""},
        {"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,QQ=="}}]}
    ],"tools":[{"function":{"name":"f"}}],"tool_choice":"required"});
    let out=convert(json!({"kind":"qwenwork","model":"qwen4-max","chat":chat,"messages":true,"reasoning":true,"effort":"high"})).unwrap();
    assert_eq!(out["system"][0]["text"], "safe");
    assert_eq!(
        out["messages"][0]["content"][0]["input"]["value"],
        json!([1, 2])
    );
    assert_eq!(out["messages"][1]["content"][1]["source"]["data"], "QQ==");
    assert_eq!(out["tool_choice"]["type"], "any");
    assert_eq!(out["output_config"]["effort"], "high");
}

#[test]
fn malformed_arguments_return_no_payload() {
    let chat =
        json!({"messages":[{"role":"assistant","tool_calls":[{"function":{"arguments":"{"}}]}]});
    assert_eq!(messages::convert("a", &chat).unwrap_err(), "arguments");
}
