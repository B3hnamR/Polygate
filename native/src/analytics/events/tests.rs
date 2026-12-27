use super::*;

#[tokio::test]
async fn events_parity() {
    let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/events.json"));
    let cases: Vec<Value> = serde_json::from_slice(bytes).unwrap();
    let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1)
        .connect("sqlite::memory:").await.unwrap();
    sqlx::query("CREATE TABLE events(id INTEGER PRIMARY KEY,time INTEGER,level TEXT,source TEXT,message TEXT,detail TEXT)")
        .execute(&db).await.unwrap();
    for i in 0..12usize {
        let detail = [None, Some("false"), Some("0"), Some(r#"{"key":"模型"}"#), Some("malformed")][i % 5];
        let message = if i == 5 { r"100%_done\ok".to_owned() } else { format!("event {i}") };
        sqlx::query("INSERT INTO events(time,level,source,message,detail) VALUES (?,?,?,?,?)")
            .bind(1_700_000_000_000_i64 + i as i64)
            .bind(["info", "warn", "error"][i % 3])
            .bind(["gateway", "routes"][i % 2])
            .bind(message).bind(detail).execute(&db).await.unwrap();
    }
    assert_eq!(cases.len(), 12);
    for (i, sample) in cases.iter().enumerate() {
        let filter: Filter = serde_json::from_value(sample["filter"].clone()).unwrap();
        assert_eq!(
            page(&db, &filter).await.unwrap(),
            sample["page"],
            "page {i}"
        );
        for (json, key) in [(true, "ndjson"), (false, "text")] {
            let actual = download(&db, &filter, json).await.unwrap();
            assert_eq!(actual, sample[key].as_str().unwrap(), "{key} {i}");
        }
    }
    db.close().await;
}
