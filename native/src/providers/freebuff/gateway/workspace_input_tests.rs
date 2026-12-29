use super::*;

#[test]
fn workspace_input_requires_one_plain_user_message_without_tools() {
    let settings = json!({"freebuff":{"workspace":{"workspaceId":"example"}}});
    let valid = json!({"workspace_id":"example","model":"deepseek/deepseek-v4-flash",
        "messages":[{"role":"user","content":"Explain README"}]});
    assert!(accepts_chat(&valid));
    assert_eq!(chat_prompt(&settings, &valid), Some("Explain README"));
    let mut wrong = valid.clone();
    wrong["workspace_id"] = json!("wrong");
    assert_eq!(chat_prompt(&settings, &wrong), None);
    for patch in [
        json!({"messages":[{"role":"system","content":"sys"}]}),
        json!({"messages":[{"role":"user","content":"hi"},{"role":"user","content":"again"}]}),
        json!({"messages":[{"role":"user","content":"hi","name":"extra"}]}),
        json!({"messages":[{"role":"user","content":" "}]}),
        json!({"stream":"true"}),
        json!({"tools":[]}),
    ] {
        let mut body = valid.clone();
        body.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(!accepts_chat(&body), "{body}");
    }
}

#[test]
fn workspace_pending_journal_accepts_only_local_json_filenames() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| {
        journal_path(
            dir.path(),
            &json!({"freebuff":{"workspace":{"pendingPath":name}}}),
        )
    };
    for invalid in [
        "../escape.json",
        r"C:\Windows\System32\evil.json",
        "/tmp/evil.json",
        "sub/name.json",
        "CON.json",
        "nul.txt.json",
        "COM1.json",
        "lpt9.json",
        ".hidden.json",
    ] {
        assert!(path(invalid).is_err(), "{invalid}");
    }
    let base = dir.path().join("providers/freebuff");
    assert_eq!(path("").unwrap(), base.join("pending.json"));
    assert_eq!(
        path("custom-pending.json").unwrap(),
        base.join("custom-pending.json")
    );
}
