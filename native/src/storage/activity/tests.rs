use super::*;
use sqlx::Executor;

const NOW: i64 = 1_800_000_000_000;

fn entry(index: i64, time: i64, status: i64) -> Entry {
    serde_json::from_value(serde_json::json!({
        "id":1,"now":NOW,"row":{
            "id":index.to_string(),"time":time,"model":"demo","provider":"fixture",
            "protocol":"chat","route":"local","status":status,"ms":30,
            "input":9,"output":2,"error":"","keyId":"fixture",
            "detail":"{}","accountId":"account"
        }
    }))
    .unwrap()
}

async fn db() -> SqliteConnection {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    db.execute(include_str!("../schema/base.sql"))
        .await
        .unwrap();
    db.execute(include_str!("../schema/fault.sql"))
        .await
        .unwrap();
    db.execute("ALTER TABLE requests ADD COLUMN detail TEXT; ALTER TABLE requests ADD COLUMN session TEXT; ALTER TABLE requests ADD COLUMN accountId TEXT").await.unwrap();
    db.execute(include_str!("../schema/rollups.sql"))
        .await
        .unwrap();
    db
}

#[tokio::test]
async fn failed_rollup_preserves_prune_clock_and_allows_retry() {
    let mut db = db().await;
    let mut last = 0;
    db.execute("CREATE TRIGGER stop_account BEFORE INSERT ON usage_accounts_daily BEGIN SELECT RAISE(ABORT,'disk error'); END").await.unwrap();
    assert!(entry(1, NOW, 503).commit(&mut db, &mut last).await.is_err());
    assert_eq!(last, 0);
    db.execute("DROP TRIGGER stop_account").await.unwrap();
    entry(1, NOW, 503).commit(&mut db, &mut last).await.unwrap();
    assert_eq!(last, NOW);
    for table in [
        "usage_daily",
        "usage_keys_daily",
        "usage_accounts_daily",
        "usage_hourly",
    ] {
        let sql = format!("SELECT requests,errors,input,output FROM {table}");
        let result: (i64, i64, i64, i64) = sqlx::query_as(&sql).fetch_one(&mut db).await.unwrap();
        assert_eq!(result, (1, 1, 9, 2));
    }
}

#[tokio::test]
async fn preserves_failure_details_and_latest_fifty_successes() {
    let mut db = db().await;
    let mut last = NOW;
    for i in 1..=53 {
        entry(i, NOW - i, 200)
            .commit(&mut db, &mut last)
            .await
            .unwrap();
    }
    entry(54, NOW - 54, 500)
        .commit(&mut db, &mut last)
        .await
        .unwrap();
    entry(55, NOW - 8 * 86_400_000, 500)
        .commit(&mut db, &mut last)
        .await
        .unwrap();
    retention::prune(&mut db, NOW).await.unwrap();
    let result: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(detail),sum(status=500 AND detail IS NOT NULL) FROM requests",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(result, (54, 51, 1));
}
