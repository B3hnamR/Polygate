use super::{
    ensure_key,
    vault::load,
    vault_write::{commit, save, snapshot},
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn settings(n: u64) -> Value {
    json!({"providers":[
        {"id":"zai","kind":"zai","name":"fixture"},
        {"id":"../模型","kind":"openai"},
        {"id":"nexamodel","kind":"openai"},
        {"id":"opencode","kind":"free"}
    ],"zai":{"value":n},"deepai":{"value":true},"customOption":"retained"})
}

fn files(root: &Path, kind: &str) -> Vec<PathBuf> {
    let mut files = fs::read_dir(root.join("providers").join(kind))
        .unwrap()
        .map(|r| r.unwrap().path())
        .collect::<Vec<_>>();
    files.sort();
    files
}

#[test]
fn interrupted_switch_cleans_only_new_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ensure_key(root).unwrap();
    save(root, settings(1)).unwrap();
    let old = files(root, "zai");
    let stable = files(root, "deepai");
    let bytes = fs::read(&stable[0]).unwrap();
    let manifest = fs::read(root.join("settings.vault")).unwrap();
    let result = commit(root, settings(2), |_, _| {
        assert_eq!(files(root, "zai").len(), 2);
        assert_eq!(load(root)?.unwrap(), settings(1));
        Err(io::Error::other("simulated replacement failure"))
    });
    assert!(result.is_err());
    assert_eq!(files(root, "zai"), old);
    assert_eq!(fs::read(root.join("settings.vault")).unwrap(), manifest);
    save(root, settings(2)).unwrap();
    assert!(!old[0].exists());
    assert_eq!(fs::read(&stable[0]).unwrap(), bytes);
    assert_eq!(load(root).unwrap().unwrap(), settings(2));
}

#[test]
fn invalid_inputs_or_lost_key_cannot_replace_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ensure_key(root).unwrap();
    save(root, settings(1)).unwrap();
    let index = root.join("settings.vault");
    let old = fs::read(&index).unwrap();
    assert!(save(root, json!({"providers":[{}]})).is_err());
    let file = files(root, "zai").remove(0);
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, b"broken").unwrap();
    assert!(load(root).is_err());
    assert_eq!(fs::read(&index).unwrap(), old);
    assert!(save(root, settings(2)).is_err());
    assert!(snapshot(root, 1).is_err());
    fs::write(&file, bytes).unwrap();
    fs::remove_file(root.join("vault.key")).unwrap();
    assert!(save(root, settings(2)).is_err());
    assert!(!root.join("vault.key").exists());
    assert_eq!(fs::read(index).unwrap(), old);
}

#[test]
fn snapshot_is_independent_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ensure_key(root).unwrap();
    save(root, settings(1)).unwrap();
    snapshot(root, 123).unwrap();
    save(root, settings(2)).unwrap();
    assert!(snapshot(root, 123).is_err());
    let restore = tempfile::tempdir().unwrap();
    fs::copy(root.join("vault.key"), restore.path().join("vault.key")).unwrap();
    fs::copy(
        root.join("settings.vault.before-restore-123"),
        restore.path().join("settings.vault"),
    )
    .unwrap();
    assert_eq!(load(restore.path()).unwrap().unwrap(), settings(1));
}

#[tokio::test]
async fn workspace_upgrade_archives_once_and_restore_cannot_reactivate_the_internal_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ensure_key(root).unwrap();
    let key = fs::read(root.join("vault.key")).unwrap();
    let mut old = settings(7);
    old["agent"] = json!({"trustedFolders":["old"]});
    old["keys"] = json!([{"id":"internal","agent":true},{"id":"user","value":"client"}]);
    old["defaultKeyId"] = json!("user");
    old["mcp"] = json!({"agentTools":[1],"servers":[{"keys":["internal"]}]});
    let sealed = super::crypto::seal(&key, &serde_json::to_vec(&old).unwrap()).unwrap();
    fs::write(root.join("settings.vault"), sealed).unwrap();

    super::prepare(root).await.unwrap();
    let active = load(root).unwrap().unwrap();
    assert_eq!(active["keys"], json!([{"id":"user","value":"client"}]));
    assert_eq!(active["defaultKeyId"], "user");
    assert_eq!(active["zai"], old["zai"]);
    assert_eq!(active["mcp"], json!({"servers":[{"keys":["internal"]}]}));
    assert!(active.get("agent").is_none());
    super::prepare(root).await.unwrap();
    let backups: Vec<_> = fs::read_dir(root)
        .unwrap()
        .flatten()
        .filter(|f| {
            f.file_name()
                .to_string_lossy()
                .starts_with("settings.vault.before-restore-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    let restore = tempfile::tempdir().unwrap();
    fs::write(restore.path().join("vault.key"), key).unwrap();
    fs::copy(backups[0].path(), restore.path().join("settings.vault")).unwrap();
    assert_eq!(load(restore.path()).unwrap().unwrap(), old);
    save(root, old).unwrap();
    assert_eq!(load(root).unwrap().unwrap(), active);
}

#[test]
fn vault_writer_preserves_index_across_key_and_revision_failures_then_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("模型 profile");
    fs::create_dir(&root).unwrap();
    ensure_key(&root).unwrap();
    let original = settings(1);
    save(&root, original.clone()).unwrap();
    let mut changed = original.clone();
    changed["providers"].as_array_mut().unwrap().reverse();
    changed["enabled"] = json!(false);
    save(&root, changed.clone()).unwrap();
    assert_eq!(load(&root).unwrap().unwrap(), changed);
    let index = root.join("settings.vault");
    let committed = fs::read(&index).unwrap();
    let key = root.join("vault.key");
    let master = fs::read(&key).unwrap();
    let mut wrong = master.clone();
    wrong[0] ^= 1;
    fs::write(&key, wrong).unwrap();
    assert!(save(&root, original.clone()).is_err());
    assert_eq!(fs::read(&index).unwrap(), committed);
    fs::write(key, master).unwrap();
    let revision = files(&root, "zai").remove(0);
    let intact = fs::read(&revision).unwrap();
    fs::write(&revision, b"broken").unwrap();
    assert!(save(&root, original.clone()).is_err());
    assert_eq!(fs::read(index).unwrap(), committed);
    fs::write(revision, intact).unwrap();
    save(&root, original.clone()).unwrap();
    assert_eq!(load(&root).unwrap().unwrap(), original);
}

#[test]
fn provider_secrets_are_isolated_from_manifest_and_custom_names_are_hashed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    ensure_key(root).unwrap();
    let mut source = settings(1);
    source["providers"][1]["apiKey"] = json!("fixture-secret");
    save(root, source.clone()).unwrap();
    let key = fs::read(root.join("vault.key")).unwrap();
    let bytes = fs::read(root.join("settings.vault")).unwrap();
    let manifest: Value =
        serde_json::from_slice(&super::crypto::open(&key, bytes).unwrap()).unwrap();
    assert_eq!(manifest["providers"], json!([]));
    assert!(manifest.get("zai").is_none());
    assert!(!manifest.to_string().contains("fixture-secret"));
    let names: Vec<_> = fs::read_dir(root.join("providers"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names.len(), 5);
    let custom = names
        .iter()
        .find_map(|s| s.strip_prefix("custom-"))
        .unwrap();
    assert_eq!(custom.len(), 64);
    assert!(
        custom
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_eq!(load(root).unwrap().unwrap(), source);
}
