use super::provider_paths::prepare;
use std::fs;

#[test]
fn creates_all_data_folders_and_moves_only_known_v2_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("proxies")).unwrap();
    fs::create_dir(root.join("bridge")).unwrap();
    fs::write(root.join("bridge/fixture"), "bridge-data").unwrap();
    fs::write(root.join("proxies/deepai_clean_proxies.json"), "demo").unwrap();
    fs::write(root.join("proxies/unrelated"), "leave").unwrap();
    prepare(root).unwrap();
    prepare(root).unwrap();
    for kind in [
        "zai",
        "deepai",
        "qwenwork",
        "freebuff",
        "workbuddy",
        "kilo",
        "opencode",
        "nexamodel",
    ] {
        assert!(root.join("providers").join(kind).join("data").is_dir());
    }
    assert_eq!(
        fs::read(root.join("providers/opencode/data/bridge/fixture")).unwrap(),
        b"bridge-data"
    );
    assert_eq!(
        fs::read(root.join("providers/deepai/data/proxies/deepai_clean_proxies.json")).unwrap(),
        b"demo"
    );
    assert_eq!(fs::read(root.join("proxies/unrelated")).unwrap(), b"leave");
}

#[test]
fn conflict_in_another_folder_prevents_any_move() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    prepare(root).unwrap();
    let source = root.join("freebuff-device-key.json");
    let last = root.join("zai-autogen.json");
    let new = root.join("providers/zai/data/zai-autogen.json");
    fs::write(&source, "first").unwrap();
    fs::write(&last, "old").unwrap();
    fs::write(&new, "new").unwrap();
    assert_eq!(
        prepare(root).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(source).unwrap(), b"first");
    assert_eq!(fs::read(last).unwrap(), b"old");
    assert_eq!(fs::read(new).unwrap(), b"new");
}

#[cfg(unix)]
#[test]
fn nested_proxy_symlink_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("proxies")).unwrap();
    assert!(prepare(root.path()).is_err());
}
