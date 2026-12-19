use serde_json::{Value, json};
use sqlx::{Row, SqlitePool, sqlite::SqliteRow};

fn totals(row: &SqliteRow) -> sqlx::Result<Value> {
    let mut result = json!({});
    for field in ["requests", "errors", "input", "output"] {
        result[field] = Value::from(row.try_get::<i64, _>(field)?);
    }
    Ok(result)
}

pub async fn agent(pool: &SqlitePool, session: &str) -> sqlx::Result<Value> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT COUNT(*) requests,
        COALESCE(SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),0) errors,
        COALESCE(SUM(input),0) input, COALESCE(SUM(output),0) output,
        COALESCE(MAX(time),0) last FROM requests WHERE session=?",
    )
    .bind(session)
    .fetch_one(&mut *tx)
    .await?;
    let mut result = totals(&row)?;
    result["last"] = Value::from(row.try_get::<i64, _>("last")?);
    let mut routes = Vec::new();
    for route in sqlx::query(
        "SELECT route,COUNT(*) n FROM requests WHERE session=?
            GROUP BY route ORDER BY n DESC,MAX(time) DESC",
    )
    .bind(session)
    .fetch_all(&mut *tx)
    .await?
    {
        routes.push(
            json!({"route":route.try_get::<Option<String>,_>("route")?.unwrap_or_default(),
            "requests":route.try_get::<i64,_>("n")?}),
        );
    }
    tx.commit().await?;
    result["routes"] = Value::Array(routes);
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
