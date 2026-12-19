use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

// Count distinct days over all outcome types, including old unknown types.
pub async fn outcomes(db: &SqlitePool, first: i64) -> sqlx::Result<Value> {
    let rows = sqlx::query(
        "SELECT route,COUNT(DISTINCT day) active,
        SUM(CASE WHEN outcome='ok' THEN n ELSE 0 END) ok,
        SUM(CASE WHEN outcome='refused' THEN n ELSE 0 END) refused,
        SUM(CASE WHEN outcome='used_up' THEN n ELSE 0 END) used_up,
        SUM(CASE WHEN outcome='redirected' THEN n ELSE 0 END) redirected,
        SUM(CASE WHEN outcome='failed' THEN n ELSE 0 END) failed
        FROM route_outcomes WHERE day>=? GROUP BY route ORDER BY route",
    )
    .bind(first)
    .fetch_all(db)
    .await?;
    let mut totals = Vec::with_capacity(rows.len());
    for r in rows {
        totals.push(json!({"route":r.try_get::<String,_>("route")?,
            "activeDays":r.try_get::<i64,_>("active")?,
            "ok":r.try_get::<i64,_>("ok")?,
            "refused":r.try_get::<i64,_>("refused")?,
            "usedUp":r.try_get::<i64,_>("used_up")?,
            "redirected":r.try_get::<i64,_>("redirected")?,
            "failed":r.try_get::<i64,_>("failed")?}));
    }
    Ok(Value::Array(totals))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Executor;
    #[tokio::test]
    async fn relay_days_are_distinct_and_start_inclusive() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        db.execute("CREATE TABLE route_outcomes(day INTEGER,route TEXT,outcome TEXT,n INTEGER)")
            .await
            .unwrap();
        db.execute("INSERT INTO route_outcomes VALUES(8,'b','ok',9),(9,'a','failed',2),(9,'a','used_up',1),(10,'a','failed',3)").await.unwrap();
        assert_eq!(
            outcomes(&db, 9).await.unwrap(),
            json!([{"route":"a","activeDays":2,"ok":0,"refused":0,"usedUp":1,"redirected":0,"failed":5}])
        );
    }
}
