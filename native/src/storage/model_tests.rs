use super::*;
use sqlx::Executor;

fn replace(key: &str, data: &str, removed: &[&str]) -> Batch {
    Batch {
        id: 1,
        updates: vec![(key.to_owned(), data.to_owned())],
        removed: removed.iter().map(|s| s.to_string()).collect(),
    }
}

async fn rows(db: &mut SqliteConnection) -> Vec<String> {
    sqlx::query_scalar("SELECT data FROM models ORDER BY id")
        .fetch_all(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn failed_delete_rolls_back_upsert_and_next_commit_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    super::super::database::prepare(root).await.unwrap();
    let mut db = open(root).await.unwrap();
    let old = r#"{"id":"a","priority":5}"#;
    let new = r#"{"id":"b","name":"模型","extra":{"n":9}}"#;
    replace("a", old, &[]).commit(&mut db).await.unwrap();
    db.execute("CREATE TRIGGER stop_delete BEFORE DELETE ON models BEGIN SELECT RAISE(ABORT,'disk error'); END").await.unwrap();
    assert!(replace("b", new, &["a"]).commit(&mut db).await.is_err());
    assert_eq!(rows(&mut db).await, vec![old]);
    db.execute("DROP TRIGGER stop_delete").await.unwrap();
    replace("b", new, &["a"]).commit(&mut db).await.unwrap();
    db.close().await.unwrap();
    let mut db = open(root).await.unwrap();
    assert_eq!(rows(&mut db).await, vec![new]);
    assert!(replace("x", new, &["b"]).commit(&mut db).await.is_err());
    assert_eq!(rows(&mut db).await, vec![new]);
    db.close().await.unwrap();
}
