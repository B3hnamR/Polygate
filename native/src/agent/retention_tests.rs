use super::*;

#[test]
fn protects_turns_baselines_and_recent_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("backups");
    let base = root.join("baselines");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&base).unwrap();
    let ids = ["a", "b", "c", "d"].map(|s| s.repeat(64));
    let now = std::time::SystemTime::now();
    for id in &ids {
        let file = fs::File::create(dir.join(id)).unwrap();
        if id != &ids[3] {
            file.set_modified(now - std::time::Duration::from_secs(7200))
                .unwrap();
        }
    }
    let file = base.join(format!("{}.json", ids[1]));
    let begin = |keep| Request::Begin {
        root: root.into(),
        now: now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64,
        keep,
        refs: HashSet::from([ids[0].clone()]),
    };
    fs::write(&file, b"invalid").unwrap();
    assert!(dispatch(begin(true)).is_err());
    assert!(dir.join(&ids[2]).exists());
    fs::write(
        &file,
        serde_json::json!({"files":{"nested/file":{"hash":ids[1]}}}).to_string(),
    )
    .unwrap();
    assert_eq!(dispatch(begin(true)).unwrap(), 1);
    assert!(!dir.join(&ids[2]).exists());
    assert!(dir.join(&ids[1]).exists());
    assert_eq!(dispatch(begin(false)).unwrap(), 1);
    assert!(!file.exists());
    assert!(dir.join(&ids[0]).exists());
    assert!(dir.join(&ids[3]).exists());
}

#[test]
fn cancellation_drops_pending_work() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("backups");
    fs::create_dir(&dir).unwrap();
    for i in 0..=BATCH {
        fs::write(dir.join(format!("{i:064x}")), b"x").unwrap();
    }
    let req = Request::Begin {
        root: tmp.path().into(),
        now: 0,
        keep: true,
        refs: HashSet::new(),
    };
    assert_eq!(dispatch(req).unwrap(), 256);
    assert_eq!(dispatch(Request::Cancel).unwrap(), 0);
    assert!(dispatch(Request::Step).is_err());
}
