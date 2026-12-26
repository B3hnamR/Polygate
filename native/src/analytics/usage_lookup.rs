use serde_json::{Value, json};
use sqlx::{Row, SqlitePool, sqlite::SqliteRow};

fn totals(row: &SqliteRow) -> sqlx::Result<Value> {
    let mut result = json!({});
    for field in ["requests", "errors", "input", "output"] {
        result[field] = Value::from(row.try_get::<i64, _>(field)?);
    }
    Ok(result)
}

pub async fn account(pool: &SqlitePool, account: &str, day: i64) -> sqlx::Result<Value> {
    let row = sqlx::query(
        "SELECT COALESCE(SUM(requests),0) requests,
        COALESCE(SUM(errors),0) errors, COALESCE(SUM(input),0) input,
        COALESCE(SUM(output),0) output,COALESCE(SUM(ms),0) ms
        FROM usage_accounts_daily WHERE account=? AND day>=?",
    )
    .bind(account)
    .bind(day - 29)
    .fetch_one(pool)
    .await?;
    let mut result = totals(&row)?;
    result["ms"] = Value::from(row.try_get::<i64, _>("ms")?);
    Ok(result)
}
