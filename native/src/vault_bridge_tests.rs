use super::*;
use serde_json::{Value, json};
use std::fs;

fn packet(master: &[u8], value: Value) -> Vec<u8> {
    let key = crypto::derive(master, "vault-bridge/v1");
    crypto::seal(key.as_ref(), &serde_json::to_vec(&value).unwrap()).unwrap()
}

fn call(root: &Path, bytes: &[u8]) -> i32 {
    let path = root.to_str().unwrap().as_bytes();
    // SAFETY: both slices live for the duration of this synchronous call.
    unsafe {
        pg_vault_commit_v1(
            path.as_ptr(),
            path.len() as u64,
            bytes.as_ptr(),
            bytes.len() as u64,
        )
    }
}

#[test]
fn rejects_incomplete_or_wrong_key_packets_without_changing_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("模型");
    fs::create_dir(&root).unwrap();
    let key = [42; 32];
    fs::write(root.join("vault.key"), key).unwrap();
    let settings = json!({"providers":[{"id":"demo","kind":"openai"}],"enabled":true});
    let save = json!({"op":"save","settings":settings});
    let bytes = packet(&key, save.clone());
    assert_eq!(call(&root, &bytes), 0);
    assert_eq!(vault::load(&root).unwrap(), Some(settings));
    let manifest = root.join("settings.vault");
    let previous = fs::read(&manifest).unwrap();
    for invalid in [
        bytes[..27].to_vec(),
        bytes[..bytes.len() - 1].to_vec(),
        packet(&[99; 32], save),
        packet(&key, json!({"op":"save","settings":{"providers":[false]}})),
        packet(&key, json!({"op":"snapshot","stamp":1,"path":"other"})),
    ] {
        assert_eq!(call(&root, &invalid), 1);
        assert_eq!(fs::read(&manifest).unwrap(), previous);
    }
    let snapshot = packet(&key, json!({"op":"snapshot","stamp":1}));
    assert_eq!(call(&root, &snapshot), 0);
    assert_eq!(call(&root, &snapshot), 2);
    assert_eq!(fs::read(&manifest).unwrap(), previous);
}

#[test]
fn absent_key_does_not_initialize_an_existing_profile() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(call(root.path(), &[0; 28]), 1);
    assert!(!root.path().join("vault.key").exists());
    assert!(!root.path().join("settings.vault").exists());
}
