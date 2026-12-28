//! Only project the approved dashboard columns. Never return session or raw request bodies.
use serde_json::{Value, json};
use sqlx::{Column, Row, SqlitePool, sqlite::SqliteRow};

fn project(row: &SqliteRow, with_detail: bool) -> sqlx::Result<Value> {
    let mut entry = json!({});
    for column in row.columns() {
        let key = column.name();
        entry[key] = match key {
            "time" | "status" | "ms" | "input" | "output" | "hasDetail" => {
                json!(row.try_get::<Option<i64>, _>(key)?)
            }
            "id" | "model" | "provider" | "protocol" | "route" | "error" | "keyId"
            | "accountId" => json!(row.try_get::<Option<String>, _>(key)?),
            _ => continue,
        };
    }
    if with_detail {
        let text: Option<String> = row.try_get("detail")?;
        entry["detail"] = text
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);
    }
    Ok(entry)
}

#[cfg(test)]
pub async fn snapshot(pool: &SqlitePool, now: i64, state: &mut Value) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let rows=sqlx::query("SELECT id,time,model,provider,protocol,route,status,ms,input,output,error,
        keyId,accountId,(detail IS NOT NULL) AS hasDetail FROM requests ORDER BY time DESC LIMIT 150")
        .fetch_all(&mut *tx).await?;
    let stats = sqlx::query(
        "SELECT COUNT(*) total, SUM(CASE WHEN status < 400 THEN 1 ELSE 0 END) success,
        COALESCE(AVG(ms),0.0) latency, COALESCE(SUM(input),0) input, COALESCE(SUM(output),0) output
        FROM requests WHERE time > ?",
    )
    .bind(now.saturating_sub(super::DAY))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    state["logs"] = Value::Array(
        rows.iter()
            .map(|r| project(r, false))
            .collect::<sqlx::Result<Vec<_>>>()?,
    );
    state["stats"] = json!({
        "total":stats.try_get::<i64,_>("total")?,
        "success":stats.try_get::<Option<i64>,_>("success")?,
        "latency":stats.try_get::<f64,_>("latency")?,
        "input":stats.try_get::<i64,_>("input")?,
        "output":stats.try_get::<i64,_>("output")?,
    });
    Ok(())
}

#[cfg(test)]
pub async fn detail(pool: &SqlitePool, id: &str) -> sqlx::Result<Option<Value>> {
    sqlx::query(
        "SELECT id,time,model,provider,protocol,route,status,ms,input,output,error,keyId,
        accountId,detail FROM requests WHERE id=?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .as_ref()
    .map(|r| project(r, true))
    .transpose()
}

pub async fn diagnostics(pool: &SqlitePool, failures: i64, baseline: i64) -> sqlx::Result<Value> {
    let mut tx = pool.begin().await?;
    let failed = sqlx::query(
        "SELECT id,time,model,protocol,route,status,ms,error,detail FROM requests
        WHERE fault=1 AND detail IS NOT NULL ORDER BY time DESC LIMIT ?",
    )
    .bind(failures.clamp(1, 100))
    .fetch_all(&mut *tx)
    .await?;
    let passed = sqlx::query(
        "SELECT id,time,model,protocol,route,status,ms,detail FROM requests
        WHERE status>0 AND status<400 AND detail IS NOT NULL ORDER BY time DESC LIMIT ?",
    )
    .bind(baseline.clamp(1, 20))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let list = |rows: &[SqliteRow]| {
        rows.iter()
            .map(|r| project(r, true))
            .collect::<sqlx::Result<Vec<_>>>()
    };
    Ok(json!({"failures":list(&failed)?,"baseline":list(&passed)?}))
}
