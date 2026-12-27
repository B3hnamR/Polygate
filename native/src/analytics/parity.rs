use super::*;
use std::process::Command;

fn compare(path: &str, actual: &Value, expected: &Value) {
    match (actual, expected) {
        (Value::Object(a), Value::Object(b)) => {
            assert_eq!(a.len(), b.len(), "{path}");
            for (key, value) in b {
                compare(
                    &format!("{path}.{key}"),
                    a.get(key).unwrap_or_else(|| panic!("missing {path}.{key}")),
                    value,
                );
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            assert_eq!(a.len(), b.len(), "{path}");
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                compare(&format!("{path}[{i}]"), x, y);
            }
        }
        (Value::Number(a), Value::Number(b)) => assert_eq!(a.as_f64(), b.as_f64(), "{path}"),
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

#[tokio::test]
#[ignore = "requires the compatibility Bun runtime"]
async fn worker_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/metrics-reference.test.ts"])
        .env("PG_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let data: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("expected.json")).unwrap()).unwrap();
    let db = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(dir.path().join("sample.sqlite"))
            .read_only(true),
    )
    .await
    .unwrap();
    verify(db, data).await;
}

#[tokio::test]
async fn offline_metrics_parity() {
    let db = SqlitePoolOptions::new().max_connections(1)
        .connect("sqlite::memory:").await.unwrap();
    sqlx::raw_sql(include_str!("../../fixtures/parity/metrics.sql"))
        .execute(&db).await.unwrap();
    let data = serde_json::from_str(include_str!("../../fixtures/parity/metrics.json")).unwrap();
    verify(db, data).await;
}

async fn verify(db: SqlitePool, data: Value) {
    let labels = &data["labels"];
    let now = labels["sampleAt"].as_i64().unwrap();
    for (i, h) in [1, 6, 24].into_iter().enumerate() {
        let mut result = summary(&db, h, now, labels).await.unwrap();
        history(&db, now, &mut result).await.unwrap();
        compare(&format!("{h}h"), &result, &data["reports"][i]);
    }
    for (i, d) in [7, 30, 90, 365].into_iter().enumerate() {
        let result = usage(&db, d, now, labels).await.unwrap();
        compare(&format!("{d}d"), &result, &data["usage"][i]);
    }
    let state = serde_json::from_value(data["state"].clone()).unwrap();
    assert_eq!(
        prometheus::render(&db, state).await.unwrap(),
        data["exposition"].as_str().unwrap()
    );
    db.close().await;
}
