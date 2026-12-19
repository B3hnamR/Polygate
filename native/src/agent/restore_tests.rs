use super::*;

fn request(base: &Path, file: &str, expected: &str, hash: &str) -> Request {
    Request {
        folder: base.into(),
        file: file.into(),
        expected: expected.into(),
        hash: hash.into(),
        mode: 0o644,
    }
}

#[test]
fn restores_exact_bytes_and_detects_concurrent_changes() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let file = "nested/file";
    let path = base.join(file);
    let bytes = b"\xff\0\r\n";
    let hash = hex(digest(&SHA256, bytes).as_ref());
    let empty = hex(digest(&SHA256, b"").as_ref());
    restore(request(base, file, "", &hash), bytes).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(restore(request(base, file, "", &empty), b"").is_err());
    assert!(restore(request(base, file, &hash, &empty), bytes).is_err());
    restore(request(base, file, &hash, &empty), b"").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    assert!(restore(request(base, file, &hash, ""), b"").is_err());
    assert!(path.exists());
    restore(request(base, file, &empty, ""), b"").unwrap();
    assert!(!path.exists());
}

#[test]
fn rejects_ambiguous_destinations() {
    let temp = tempfile::tempdir().unwrap();
    for file in ["", "../outside", "a/b/..", "/abs", "a//b", "a\\b", "./x"] {
        assert!(restore(request(temp.path(), file, "", ""), b"").is_err());
    }
}

#[cfg(unix)]
#[test]
fn refuses_a_linked_parent() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    std::os::unix::fs::symlink(base, base.join("linked")).unwrap();
    let empty = hex(digest(&SHA256, b"").as_ref());
    assert!(restore(request(base, "linked/child", "", &empty), b"").is_err());
    assert!(!base.join("child").exists());
}
