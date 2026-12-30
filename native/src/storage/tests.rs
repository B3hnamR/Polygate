use super::verify;
use std::fs;

// Fixed synthetic Node crypto vectors. Do not generate expected data with the reader under test.
const REV: &str = "edcb5f9446ba0b95b6da7b909a5477ebc561f8e3b5eb256db0ac5f60df8659dc";
const MANIFEST: &str = "010101010101010101010101f4469e0909566573ccb0b7f6a96d80fa3f84c9fa3169c8b271c6a856e2ead364f24fc2542c895609aeac3786cceaf1f09044e21dd31fbd9da23daa841ba64d00bad0b95bed98fa6d39dc5a9a08184d383f4351f2f4ab152bebbffe4505c98e441f1e169ea1f3fc8994a17b0e84edf94de5407168af90ec0d58102fbc0297d096035dc6f20f98d88a9a5b2730843c938c9c";
const BLOCK: &str = "010101010101010101010101313925fd5bb9ad67c2e256b1f955352901bb7fe193a5e16e4f796076446500265b01a88523f471c3575f238e3fbc5616d10c8f31df3808c69aa0bc95470467a057fa37823dbeb9495d089104770b89c93e27";

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn existing_worker_vault_is_checked_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    verify(root).unwrap();
    let index = root.join("settings.vault");
    let key = root.join("vault.key");
    fs::write(&index, bytes(MANIFEST)).unwrap();
    assert!(verify(root).is_err());
    assert!(!key.exists());
    fs::write(&key, [42u8; 32]).unwrap();
    assert!(verify(root).is_err());
    let pool = root.join("providers/zai");
    fs::create_dir_all(&pool).unwrap();
    let file = pool.join(format!("{REV}.vault"));
    fs::write(&file, bytes(BLOCK)).unwrap();
    verify(root).unwrap();
    let mut broken = bytes(BLOCK);
    broken[12] ^= 1;
    fs::write(&file, &broken).unwrap();
    assert!(verify(root).is_err());
    assert_eq!(fs::read(&index).unwrap(), bytes(MANIFEST));
    assert_eq!(fs::read(&file).unwrap(), broken);
    fs::remove_file(index).unwrap();
    assert!(verify(root).is_err());
}

#[test]
fn first_run_key_is_stable_and_never_replaces_invalid_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.key");
    super::ensure_key(dir.path()).unwrap();
    let first = fs::read(&path).unwrap();
    assert_eq!(first.len(), 32);
    super::ensure_key(dir.path()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), first);
    fs::write(&path, b"broken").unwrap();
    assert!(super::ensure_key(dir.path()).is_err());
    assert_eq!(fs::read(path).unwrap(), b"broken");
}

#[tokio::test]
async fn inspection_never_creates_a_profile_or_migrates_activity_or_moves_a_bad_vault() {
    use sqlx::{Connection, Executor, SqliteConnection, sqlite::SqliteConnectOptions};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    verify(&root.join("missing")).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);

    let file = root.join("activity.sqlite");
    let opts = SqliteConnectOptions::new()
        .filename(&file)
        .create_if_missing(true);
    let mut db = SqliteConnection::connect_with(&opts).await.unwrap();
    db.execute("CREATE TABLE requests(id TEXT PRIMARY KEY,time INTEGER,model TEXT,provider TEXT,protocol TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT); INSERT INTO requests(time,status) VALUES (1,200)").await.unwrap();
    db.close().await.unwrap();
    let original = fs::read(&file).unwrap();
    fs::write(root.join("vault.key"), [1; 32]).unwrap();
    verify(root).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    assert_eq!(fs::read(&file).unwrap(), original);
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(&file).read_only(true),
    )
    .await
    .unwrap();
    let columns: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pragma_table_info('requests') WHERE name='fault'")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert_eq!(columns, 0);
    db.close().await.unwrap();

    let manifest = root.join("settings.vault");
    fs::write(&manifest, b"unreadable fixture").unwrap();
    for _ in 0..2 {
        let error = verify(root).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("Restore a matching key"));
        assert_eq!(fs::read(&manifest).unwrap(), b"unreadable fixture");
        assert_eq!(fs::read(root.join("vault.key")).unwrap(), [1; 32]);
        assert_eq!(fs::read(&file).unwrap(), original);
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    }
}
