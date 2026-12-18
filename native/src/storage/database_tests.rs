use super::*;

#[tokio::test]
async fn upgrade_legacy_database_once() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute(include_str!("schema/base.sql")).await.unwrap();
    db.execute("INSERT INTO requests(id,time,status,input,output,ms) VALUES('one',0,429,2,3,111)")
        .await
        .unwrap();
    for _ in 0..2 {
        migrate(&mut db, HOUR).await.unwrap();
        for (sql, expected) in [
            ("PRAGMA user_version", 1),
            ("SELECT fault FROM requests", 1),
            ("SELECT requests FROM usage_hourly", 1),
            ("SELECT errors FROM usage_daily", 1),
            ("SELECT output FROM usage_keys_daily", 3),
            ("SELECT COUNT(*) FROM usage_accounts_daily", 0),
        ] {
            let actual: i64 = sqlx::query_scalar(sql).fetch_one(&mut db).await.unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[tokio::test]
async fn unknown_schema_version_is_preserved() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute("PRAGMA user_version=2").await.unwrap();
    assert!(migrate(&mut db, HOUR).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table'")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
