use super::usage_lookup::*;
use serde_json::json;
use sqlx::{Executor, sqlite::SqlitePoolOptions};

#[tokio::test]
async fn account_days_and_session_groups_stay_isolated() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    db.execute(include_str!("../storage/schema/base.sql"))
        .await
        .unwrap();
    db.execute("ALTER TABLE requests ADD COLUMN session TEXT; ALTER TABLE requests ADD COLUMN accountId TEXT").await.unwrap();
    db.execute(include_str!("../storage/schema/rollups.sql"))
        .await
        .unwrap();
    db.execute(
        "INSERT INTO requests(id,time,route,status,input,output,session) VALUES
        ('a',1,'A',200,3,7,'one'),('b',2,'B',503,2,0,'one'),('c',3,'C',200,5,6,'two');
        INSERT INTO usage_accounts_daily(day,account,requests,errors,input,output,ms) VALUES
        (70,'a',5,4,50,5,1),(71,'a',1,1,1,0,50),(100,'a',3,0,4,6,40),(100,'b',8,7,5,4,30)",
    )
    .await
    .unwrap();
    assert_eq!(
        agent(&db, "one").await.unwrap(),
        json!({
            "requests":2,"errors":1,"input":5,"output":7,"last":2,
            "routes":[{"route":"B","requests":1},{"route":"A","requests":1}]
        })
    );
    assert_eq!(
        account(&db, "a", 100).await.unwrap(),
        json!({
            "requests":4,"errors":1,"input":5,"output":6,"ms":90
        })
    );
    assert_eq!(agent(&db, "missing").await.unwrap()["requests"], 0);
}
