use super::*;
#[test]
fn workbuddy_scopes_chat_and_rejects_duplicate_ids() {
    let rows = [
        json!({"id":"image","tags":["Image_Generation"]}),
        json!({"id":" test ","supportsImages":true,"maxInputTokens":1024}),
    ];
    let models = workbuddy::models(&rows, "cn").unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["id"], "cn:test");
    assert_eq!(models[0]["context_length"], 1024);
    assert_eq!(models[0]["modalities"]["input"][1], "image");
    assert_eq!(
        workbuddy::models(&[rows[1].clone(), rows[1].clone()], "global").unwrap_err(),
        "invalid_id"
    );
}

#[test]
fn frontier_replaces_in_place_and_retains_default_metadata() {
    let rows = [
        json!({"key":"glm-5.3"}),
        json!({"key":"qwen4-max"}),
        json!({"key":"glm-5.3","frontier":true,"supports_tools":false}),
    ];
    let models = qwenwork::models(&rows).unwrap();
    assert_eq!(models[0]["aliases"][0], "pro");
    assert_eq!(models[0]["tool_call"], false);
    assert_eq!(models[1]["region"], "Messages");
    assert_eq!(models[1]["effort"], "high");
    assert_eq!(
        qwenwork::models(&[json!({"key":"ignored","format":"unknown"})]).unwrap_err(),
        "unsupported"
    );
}
