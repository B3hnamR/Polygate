use super::requests::{detail, diagnostics, snapshot};
use serde_json::{Value, json};
use sqlx::{Executor, sqlite::SqlitePoolOptions};

#[tokio::test]
async fn dashboard_does_not_expose_session_or_details_in_list() {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    db.execute(include_str!("../storage/schema/base.sql"))
        .await
        .unwrap();
    db.execute(include_str!("../storage/schema/fault.sql"))
        .await
        .unwrap();
    db.execute("ALTER TABLE requests ADD COLUMN detail TEXT; ALTER TABLE requests ADD COLUMN session TEXT; ALTER TABLE requests ADD COLUMN accountId TEXT").await.unwrap();
    let mut state = json!({"models":[]});
    let now = 1_800_000_000_000i64;
    snapshot(&db, now, &mut state).await.unwrap();
    assert_eq!(state["stats"]["success"], Value::Null);
    assert_eq!(state["stats"]["total"], 0);
    for (id, age, status, ms, fault) in [
        ("ok", 1, 200, 101, 0),
        ("failure", 2, 502, 200, 1),
        ("old", super::DAY, 200, 500, 0),
    ] {
        sqlx::query("INSERT INTO requests(id,time,status,ms,fault,detail,session,input,output) VALUES(?,?,?,?,?,?,?,?,?)")
            .bind(id).bind(now-age).bind(status).bind(ms).bind(fault)
            .bind(r#"{"stream":true}"#).bind("private-session").bind(5).bind(10)
            .execute(&db).await.unwrap();
    }
    snapshot(&db, now, &mut state).await.unwrap();
    assert_eq!(
        state["stats"],
        json!({"success":1,"total":2,"latency":150.5,"input":10,"output":20})
    );
    assert_eq!(state["logs"][0]["hasDetail"], 1);
    assert!(state["logs"][0].get("detail").is_none());
    assert!(!state.to_string().contains("private-session"));
    assert!(detail(&db, "absent").await.unwrap().is_none());
    let row = detail(&db, "ok").await.unwrap().unwrap();
    assert_eq!(row["detail"]["stream"], true);
    assert!(row.get("session").is_none());
    let report = diagnostics(&db, 10, 1).await.unwrap();
    assert_eq!(report["failures"][0]["id"], "failure");
    assert_eq!(report["baseline"][0]["id"], "ok");
    assert_eq!(report["baseline"].as_array().unwrap().len(), 1);
    assert!(report["baseline"][0].get("error").is_none());
    assert!(!report.to_string().contains("private-session"));
}
