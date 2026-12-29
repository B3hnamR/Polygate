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
