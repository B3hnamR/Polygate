use super::*;
use sqlx::sqlite::SqliteConnectOptions;

#[tokio::test]
#[ignore = "uses standalone logbook reference fixtures"]
async fn events_parity() {
    let temp = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/events-reference.test.ts"])
        .env("PG_PARITY_DIR", temp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(temp.path().join("events.json")).unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    let db = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(temp.path().join("events.sqlite"))
            .read_only(true),
    )
    .await
    .unwrap();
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
