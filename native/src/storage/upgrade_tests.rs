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
    assert!(!root.join("backups/pre-rust-upgrade").exists());
    let backup = root.join("backups/pre-rust-upgrade");
    fs::create_dir_all(&backup).unwrap();
    fs::write(backup.join("recover"), b"anything").unwrap();
    assert!(backup_once(root).is_err());
    assert_eq!(fs::read(backup.join("recover")).unwrap(), b"anything");
}

#[test]
fn upgrade_new_install_skips_backup_on_first_and_later_runs() {
    let dir = tempfile::tempdir().unwrap();
    backup_once(dir.path()).unwrap();
    let state = dir.path().join("state");
    directory(&state).unwrap();
    storage::ensure_key(&state).unwrap();
    storage::save_settings(&state, serde_json::json!({"providers":[]})).unwrap();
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

#[tokio::test]
async fn upgrade_after_fresh_install_keeps_beta_history_before_schema_changes() {
    use sqlx::{Connection, Executor, SqliteConnection, sqlite::SqliteConnectOptions};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    backup_once(root).unwrap();
    let state = root.join("state");
    directory(&state).unwrap();
    storage::ensure_key(&state).unwrap();
    storage::save_settings(&state, serde_json::json!({"providers":[]})).unwrap();
    backup_once(root).unwrap();
    assert!(!root.join("backups").exists());

    let key = fs::read(state.join("vault.key")).unwrap();
    let legacy =
        storage::crypto::seal(&key, br#"{"providers":[],"keys":[],"enabled":true}"#).unwrap();
    fs::write(state.join("settings.vault"), legacy).unwrap();
    let opts = SqliteConnectOptions::new()
        .filename(state.join("activity.sqlite"))
        .create_if_missing(true);
    let mut db = SqliteConnection::connect_with(&opts).await.unwrap();
    db.execute(include_str!("schema/base.sql")).await.unwrap();
    db.execute("INSERT INTO requests(id,time,model,status,input,output) VALUES('beta',1000,'demo',200,23,42)").await.unwrap();
    db.close().await.unwrap();
    backup_once(root).unwrap();
    storage::prepare(&state).await.unwrap();
    for (folder, migrated) in [
        (root.join("backups/pre-rust-upgrade/profile/state"), 0i64),
        (state, 1),
    ] {
        let opts = SqliteConnectOptions::new()
            .filename(folder.join("activity.sqlite"))
            .read_only(true);
        let mut db = SqliteConnection::connect_with(&opts).await.unwrap();
        let usage: i64 = sqlx::query_scalar("SELECT input + output FROM requests WHERE id='beta'")
            .fetch_one(&mut db)
            .await
            .unwrap();
        assert_eq!(usage, 65);
        let detail: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pragma_table_info('requests') WHERE name='detail'",
        )
        .fetch_one(&mut db)
        .await
        .unwrap();
        assert_eq!(detail, migrated);
        db.close().await.unwrap();
    }
}
