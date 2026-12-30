use super::*;
use crate::gateway::native_retry;

#[test]
fn diagnostic_counts_include_text_and_environment_structure_without_prompt_content() {
    let input = json!({"model":"example/text","stream":true,"max_tokens":32000,"tool_choice":"auto","reasoning_effort":"low",
 "messages":[{"role":"system","content":"<env>Platform: win32</env>private"},
 {"role":"user","content":[{"text":"private"},{"text":"more"}]}],
 "tools":[{"function":{"name":"private_tool"}},{}]});
    let b = body(&input, 1234);
    for (field,val) in json!({"model":"example/text","bytes":1234,"stream":true,"maxTokens":32000,"reasoningEffort":"low","toolChoice":"auto","messages":2,"tools":2,"roles":{"system":1,"user":1},"userChars":11}).as_object().unwrap(){
 assert_eq!(b[field],*val);
 }
    assert!(!b.to_string().contains("private"));
    assert_eq!(
        b["env"],
        json!({"blocks":1,"blocksWithWorkingDirectory":0,"tagPresent":true,"workingDirectoryAnywhereInSystem":false})
    );
    for (text, blocks, with) in [
        ("", 0, 0),
        ("<env>Working directory: /x</env>", 1, 1),
        ("<env>one</env><env>Working directory: /x</env>", 2, 1),
    ] {
        let v = body(&json!({"messages":[{"role":"system","content":text}]}), 1);
        assert_eq!(v["env"]["blocks"], blocks);
        assert_eq!(v["env"]["tagPresent"], blocks > 0);
        assert_eq!(v["env"]["blocksWithWorkingDirectory"], with);
    }
}

#[test]
fn diagnostic_headers_keep_only_validated_metadata_and_short_identity_digests() {
    let mut h = HeaderMap::new();
    for (name, value) in [
        ("authorization", "Bearer secret"),
        ("cookie", "session=secret"),
        ("x-opencode-session", "ses_private"),
        ("x-session-id", "private"),
        ("user-agent", "kilo/latest/7.8.17"),
        ("x-custom", "private"),
    ] {
        h.insert(name, value.parse().unwrap());
    }
    let v = headers(&h);
    assert_eq!(v["auth"], "Bearer key (6 chars)");
    assert!(
        v["names"]
            .as_array()
            .unwrap()
            .contains(&json!("authorization"))
    );
    assert_eq!(v["values"]["user-agent"], "kilo/latest/7.8.17");
    assert_eq!(
        v["identity"]["x-session-id"],
        headers(&h)["identity"]["x-session-id"]
    );
    let token = v["identity"]["x-opencode-session"].as_str().unwrap();
    let hash = token.strip_prefix("ses_\u{2026}len11#").unwrap();
    assert_eq!(hash.len(), 8);
    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(!v.to_string().contains("secret") && !v.to_string().contains("private"));
    h.insert("authorization", "Bearer public".parse().unwrap());
    h.insert("user-agent", "kilo/latest/private".parse().unwrap());
    assert_eq!(headers(&h)["auth"], "Bearer public");
    assert!(!headers(&h).to_string().contains("private"));
}

#[tokio::test]
async fn response_metadata_is_scoped_to_dispatched_request_and_taken_once() {
    let mut h = HeaderMap::new();
    for (k, v) in [
        ("retry-after", "120"),
        ("cf-ray", "abc-FRA"),
        ("set-cookie", "private"),
        ("x-ratelimit-remaining", "0"),
        ("content-type", "application/json"),
    ] {
        h.insert(k, v.parse().unwrap());
    }
    let payload = json!({"messages":[{"role":"user","content":"private"}],"tools":[{},{}]});
    let request = reqwest::Client::new()
        .post("https://example.test/v1/chat/completions?private")
        .json(&payload)
        .build()
        .unwrap();
    let (_, info) = native_retry::track_send(async {
        native_retry::sent(&request, &payload);
        assert!(native_retry::track_send(async {}).await.1.is_none());
        native_retry::response_headers(&h);
        let catalog = reqwest::Client::new().get("https://example.test/models").build().unwrap();
        native_retry::sent(&catalog, &json!({}));
        let (_, other) = native_retry::track_send(async {
            native_retry::sent(&catalog, &json!({}));
        }).await;
        assert!(other.is_none());
    })
    .await;
    let v = info.unwrap();
    assert_eq!(v["body"]["tools"], 2);
    assert_eq!(v["method"], "POST");
    assert_eq!(v["url"], "/v1/chat/completions");
    assert!(!v.to_string().contains("private"));
    let r = &v["responseHeaders"];
    assert!(
        r["names"]
            .as_array()
            .unwrap()
            .contains(&json!("set-cookie"))
    );
    assert_eq!(
        r["values"],
        json!({"retry-after":"120","cf-ray":"abc-FRA","x-ratelimit-remaining":"0","content-type":"application/json"})
    );
    assert!(native_retry::track_send(async {}).await.1.is_none());
}
