use super::*;
use crate::storage;

#[test]
fn upgrade_preserves_single_file_vault_history_and_prefs_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = root.join("state");
    directory(&state).unwrap();
    let sample: serde_json::Value =
        serde_json::from_str(include_str!("../../fixtures/parity/legacy-vault.json")).unwrap();
    let files: BTreeMap<String, Vec<u8>> = serde_json::from_value(sample["files"].clone()).unwrap();
    fs::write(state.join("settings.vault"), &files["restore.vault"]).unwrap();
    fs::write(state.join("vault.key"), &files["vault.key"]).unwrap();
    for name in [
        "activity.sqlite",
        "activity.sqlite-wal",
        "activity.sqlite-shm",
        "backup.old",
    ] {
        fs::write(state.join(name), name).unwrap();
    }
    fs::write(root.join("desktop.json"), br#"{"port":5544}"#).unwrap();
    fs::create_dir_all(root.join("backups/earlier")).unwrap();
    fs::write(root.join("backups/earlier/demo"), b"first").unwrap();
    let copy = root.join("backups/pre-rust-upgrade/profile");
    backup_once(root).unwrap();
    let initial = inventory(&copy, None, None).unwrap();
    let original = storage::load_settings(&copy.join("state")).unwrap();
    assert_eq!(original, sample["expected"]["settings"]);
    let mut next = original.clone();
    next["enabled"] = serde_json::json!(false);
    storage::save_settings(&state, next).unwrap();
    fs::write(root.join("desktop.json"), b"{}").unwrap();
    backup_once(root).unwrap();
    assert_eq!(inventory(&copy, None, None).unwrap(), initial);
    assert_eq!(
        fs::read(copy.join("desktop.json")).unwrap(),
        br#"{"port":5544}"#
    );
    assert_eq!(
        fs::read(copy.join("backups/earlier/demo")).unwrap(),
        b"first"
    );
    for name in [
        "activity.sqlite",
        "activity.sqlite-wal",
        "activity.sqlite-shm",
        "backup.old",
    ] {
        assert_eq!(
            fs::read_to_string(copy.join("state").join(name)).unwrap(),
            name
        );
    }
    assert_eq!(
        storage::load_settings(&copy.join("state")).unwrap(),
        original
    );
}

#[test]
fn upgrade_rejects_bad_vault_and_never_overwrites_an_incomplete_backup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    directory(&root.join("state")).unwrap();
    let file = root.join("state/settings.vault");
    fs::write(&file, b"broken").unwrap();
    assert!(backup_once(root).is_err());
    assert_eq!(fs::read(file).unwrap(), b"broken");
    assert_eq!(fs::read_dir(root.join("backups")).unwrap().count(), 0);
    let backup = root.join("backups/pre-rust-upgrade");
    directory(&backup).unwrap();
    fs::write(backup.join("recover"), b"anything").unwrap();
    assert!(backup_once(root).is_err());
    assert_eq!(fs::read(backup.join("recover")).unwrap(), b"anything");
}

#[test]
fn upgrade_new_install_skips_backup_on_first_and_later_runs() {
    let dir = tempfile::tempdir().unwrap();
    backup_once(dir.path()).unwrap();
    directory(&dir.path().join("state")).unwrap();
    backup_once(dir.path()).unwrap();
    assert!(!dir.path().join("backups").exists());
}

#[cfg(unix)]
#[test]
fn upgrade_does_not_follow_external_links() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    directory(&root.join("state")).unwrap();
    std::os::unix::fs::symlink(root, root.join("state/link")).unwrap();
    assert!(backup_once(root).is_err());
    assert!(!root.join("backups/pre-rust-upgrade").exists());
}

#[cfg(windows)]
#[test]
fn upgrade_refuses_an_active_writer_then_retries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    directory(&root.join("state")).unwrap();
    let writer = File::create(root.join("gateway.log")).unwrap();
    assert!(backup_once(root).is_err());
    assert!(!root.join("backups/pre-rust-upgrade").exists());
    drop(writer);
    backup_once(root).unwrap();
    assert!(root.join("backups/pre-rust-upgrade/complete").exists());
}
