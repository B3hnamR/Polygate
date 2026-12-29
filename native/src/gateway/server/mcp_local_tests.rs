use super::*;

#[test]
fn command_inherits_only_public_environment() {
    let vars = ["Path", "polygate_test", "POLYGATE_TOKEN", "PolyGate_Home"]
        .into_iter()
        .map(|name| (name.into(), "value".into()));
    let kept: Vec<_> = public_environment(vars).collect();
    assert_eq!(kept, vec![("Path".into(), "value".into())]);
    let mut entry = McpServerEntry {
        command: Some("npx".into()),
        args: vec!["one two".into(), "a\nb".into()],
        cwd: Some("work dir".into()),
        ..Default::default()
    };
    entry.env.insert("FIXTURE".into(), "a\nb".into());
    let cmd = local_command(&entry).unwrap();
    let cmd = cmd.as_std();
    assert_eq!(
        cmd.get_current_dir(),
        Some(std::path::Path::new("work dir"))
    );
    assert!(cmd.get_args().eq(["one two", "a\nb"]));
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k == "FIXTURE" && v == Some("a\nb".as_ref()))
    );
    assert!(!cmd.get_envs().any(|(k, _)| {
        k.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("POLYGATE_")
    }));
    entry.command = Some(" ".into());
    assert!(local_command(&entry).is_err());
    entry.command = Some("npx".into());
    entry.args = vec!["a".into(); 101];
    assert!(local_command(&entry).is_err());
    entry.args.clear();
    entry.env.insert("LONG".into(), "x".repeat(1024 * 1024));
    assert!(local_command(&entry).unwrap_err().contains("1 MiB"));
}

#[test]
fn refresh_publishes_only_latest_enabled_server_revision() {
    let hub = McpHub::default();
    let mut server = McpServerEntry {
        id: "s".into(),
        enabled: true,
        url: Some("http://old.invalid".into()),
        ..Default::default()
    };
    hub.upsert_server(server.clone());
    let begin = || {
        hub.begin_refresh("s", Some("http://old.invalid"))
            .unwrap()
            .1
    };
    let tools = |name: &str| {
        Ok(vec![McpToolSpec {
            server_id: "s".into(),
            name: name.into(),
            exposed_name: format!("s__{name}"),
            description: String::new(),
            input_schema: json!({}),
        }])
    };
    let older = begin();
    let newer = begin();
    assert_eq!(hub.finish_refresh("s", newer, tools("new")), Ok(1));
    assert!(hub.finish_refresh("s", older, tools("old")).is_err());
    assert_eq!(hub.visible_tools()[0].name, "new");
    let pending = begin();
    server.url = Some("http://new.invalid".into());
    hub.upsert_server(server.clone());
    assert!(hub.visible_tools().is_empty());
    assert!(hub.finish_refresh("s", pending, tools("old")).is_err());
    assert!(hub.begin_refresh("s", Some("http://old.invalid")).is_err());
    for change in ["replace", "disable", "delete", "reset"] {
        hub.upsert_server(server.clone());
        let (_, ticket) = hub.begin_refresh("s", server.url.as_deref()).unwrap();
        match change {
            "replace" => hub.upsert_server(server.clone()),
            "disable" => hub.upsert_server(McpServerEntry {
                enabled: false,
                ..server.clone()
            }),
            "delete" => assert!(hub.remove_server("s")),
            _ => hub.replace_servers(vec![]),
        }
        assert!(
            hub.finish_refresh("s", ticket, Err("stale".into()))
                .unwrap_err()
                .contains("superseded")
        );
        if change != "replace" {
            assert!(hub.begin_refresh("s", server.url.as_deref()).is_err());
        }
    }
}

#[tokio::test]
async fn local_reply_keeps_split_unicode() {
    let text = json!({"id":1,"result":"你好 🌍"}).to_string() + "\n";
    let mut reader = BufReader::with_capacity(1, text.as_bytes());
    let result = read_stdio_for_id(&mut reader, 1, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(result["result"], "你好 🌍");
}

#[test]
fn assigned_suffix_cannot_shadow_another_mcp_tool() {
    let hub = McpHub::default();
    hub.upsert_server(McpServerEntry {
        id: "s".into(),
        enabled: true,
        ..Default::default()
    });
    let tool = |name: &str| McpToolSpec {
        server_id: "s".into(),
        name: name.into(),
        exposed_name: String::new(),
        input_schema: json!({}),
        description: String::new(),
    };
    hub.set_server_tools("s", vec![tool("a.b"), tool("a b")]);
    let taken = hub.visible_tools()[1].exposed_name[3..].to_string();
    hub.set_server_tools("s", vec![tool(&taken), tool("a.b"), tool("a b")]);
    let specs = hub.visible_tools();
    assert_eq!(specs.len(), 3);
    assert_eq!(
        hub.resolve_tool(&format!("s__{taken}")).unwrap().name,
        taken
    );
    for t in specs {
        assert_eq!(hub.resolve_tool(&t.exposed_name).unwrap().name, t.name);
    }
}
