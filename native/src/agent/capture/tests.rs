use super::*;
use std::path::Path;

fn request(base: &Path) -> Request {
    Request {
        folder: base.join("project"),
        root: base.join("store"),
        key: "a".repeat(64),
        files: 20000,
        bytes: 256 * 1024 * 1024,
    }
}

#[test]
fn repairs_missing_or_corrupted_blobs_and_preserves_binary() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let req = request(base);
    fs::create_dir(&req.folder).unwrap();
    let data = b"\x00\xff\r\n";
    fs::write(req.folder.join("binary"), data).unwrap();
    let result = capture(req).unwrap();
    assert!(result.excluded.is_empty());
    assert!(
        serde_json::to_value(&result)
            .unwrap()
            .get("limited")
            .is_none()
    );
    let id = &result.files["binary"].hash;
    let blob = base.join("store/backups").join(id);
    assert_eq!(fs::read(&blob).unwrap(), data);
    fs::write(&blob, b"abcd").unwrap();
    assert_eq!(&capture(request(base)).unwrap().files["binary"].hash, id);
    assert_eq!(fs::read(&blob).unwrap(), data);
    fs::remove_file(&blob).unwrap();
    assert_eq!(&capture(request(base)).unwrap().files["binary"].hash, id);
    assert_eq!(fs::read(&blob).unwrap(), data);
}

#[test]
fn skipped_and_unvisited_paths_are_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let mut req = request(temp.path());
    for name in [".git", "venv", ".venv", "node_modules", "src"] {
        fs::create_dir_all(req.folder.join(name)).unwrap();
        fs::write(req.folder.join(name).join("nested"), b"x").unwrap();
    }
    fs::write(req.folder.join("a"), b"abc").unwrap();
    fs::write(req.folder.join("b"), b"x").unwrap();
    req.bytes = 2;
    req.files = 2;
    let result = capture(req).unwrap();
    assert!(result.limited);
    assert_eq!(result.files.len(), 1);
    assert!(result.files.contains_key("b"));
    assert!(result.excluded.contains(&String::new()));
    assert!(result.excluded.contains(&"a".to_owned()));
    let full = capture(request(temp.path())).unwrap();
    assert_eq!(full.files.len(), 3);
    assert!(full.files.contains_key("src/nested"));
    assert_eq!(full.excluded.len(), 4);
}

#[test]
fn rejects_bad_keys_and_excludes_nested_storage() {
    let temp = tempfile::tempdir().unwrap();
    let mut req = request(temp.path());
    fs::create_dir(&req.folder).unwrap();
    req.key = "../bad".into();
    assert!(capture(req).is_err());
    let mut req = request(temp.path());
    req.root = req.folder.join("private");
    let result = capture(req).unwrap();
    assert_eq!(result.excluded, vec!["private"]);
    assert!(result.files.is_empty());
}

#[cfg(unix)]
#[test]
fn excludes_linked_files_and_folders() {
    let temp = tempfile::tempdir().unwrap();
    let req = request(temp.path());
    fs::create_dir(&req.folder).unwrap();
    fs::write(temp.path().join("outside"), b"x").unwrap();
    for target in ["outside", "."] {
        std::os::unix::fs::symlink(
            temp.path().join(target),
            req.folder.join(format!("link{target}")),
        )
        .unwrap();
    }
    let result = capture(req).unwrap();
    assert!(result.files.is_empty());
    assert_eq!(result.excluded.len(), 2);
}
