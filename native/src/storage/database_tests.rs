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

#[tokio::test]
async fn schema_upgrade_keeps_larger_hours_and_backfills_missing_model_key_and_account_totals() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute(include_str!("schema/base.sql")).await.unwrap();
    db.execute("ALTER TABLE requests ADD COLUMN accountId TEXT;
        INSERT INTO requests(id,time,model,route,status,input,output,ms,keyId,accountId) VALUES
        ('one',7200000,'alpha','local',429,1,0,40,'key','abc'),
        ('two',3600000,'beta','',200,3,5,120,null,null);
        CREATE TABLE usage_hourly(hour INTEGER PRIMARY KEY, requests INTEGER, errors INTEGER, input INTEGER, output INTEGER, ms INTEGER);
        INSERT INTO usage_hourly VALUES (1,9,3,200,30,123);").await.unwrap();
    for action in [
        "SELECT 1",
        "PRAGMA user_version=0; DELETE FROM usage_hourly WHERE hour=2",
        "DELETE FROM requests",
    ] {
        db.execute(action).await.unwrap();
        migrate(&mut db, 2 * HOUR).await.unwrap();
        let hours = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(
            "SELECT * FROM usage_hourly ORDER BY hour",
        )
        .fetch_all(&mut db)
        .await
        .unwrap();
        assert_eq!(hours, [(1, 9, 3, 200, 30, 123), (2, 1, 1, 1, 0, 40)]);
        for (sql, expected) in [
            ("SELECT SUM(requests) FROM usage_daily", 2),
            (
                "SELECT errors FROM usage_daily WHERE model='alpha' AND route='local'",
                1,
            ),
            ("SELECT output FROM usage_keys_daily WHERE key=''", 5),
            ("SELECT ms FROM usage_keys_daily WHERE key='key'", 40),
            (
                "SELECT input FROM usage_accounts_daily WHERE account='abc'",
                1,
            ),
            ("SELECT COUNT(*) FROM usage_accounts_daily", 1),
        ] {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(sql)
                    .fetch_one(&mut db)
                    .await
                    .unwrap(),
                expected,
                "{sql}"
            );
        }
    }
}
