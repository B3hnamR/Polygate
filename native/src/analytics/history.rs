use super::MINUTE;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::collections::BTreeMap;

pub async fn history(pool: &SqlitePool, now: i64, out: &mut Value) -> sqlx::Result<()> {
    let end = now / MINUTE;
    let start = end - 1439;
    let mut tx = pool.begin().await?;
    let mut performance: Vec<Value> = (end - 29..=end)
        .map(|t| json!({"time":t*MINUTE,"requests":0,"latency":null,"speed":null}))
        .collect();
    for (slot, n, latency, tokens, ms) in
        sqlx::query_as::<_, (i64, i64, f64, i64, i64)>(include_str!("queries/performance.sql"))
            .bind((end - 29) * MINUTE)
            .bind(now)
            .fetch_all(&mut *tx)
            .await?
    {
        let speed = (ms > 0).then(|| (tokens as f64 * 10000. / ms as f64).round() / 10.);
        performance[(slot - end + 29) as usize] =
            json!({"time":slot*MINUTE,"requests":n,"latency":latency.round() as i64,"speed":speed});
    }
    let mut providers = BTreeMap::<String, [(i64, i64); 24]>::new();
    for (id, hour, observed, healthy) in
        sqlx::query_as::<_, (String, i64, i64, i64)>(include_str!("queries/health.sql"))
            .bind(start)
            .bind(start * MINUTE)
            .bind(now)
            .fetch_all(&mut *tx)
            .await?
    {
        providers.entry(id).or_default()[hour as usize] = (observed, healthy);
    }
    tx.commit().await?;
    out["performance"] = Value::Array(performance);

    let mut history = Vec::with_capacity(providers.len());
    for (provider, values) in providers {
        let mut hours = Vec::with_capacity(24);
        for (i, (observed, healthy)) in values.iter().enumerate() {
            hours.push(json!({
                "time": (start + i as i64 * 60) * MINUTE,
                "observed": observed,
                "healthy": healthy
            }));
        }
        history.push(json!({
            "provider": provider,
            "hours": hours,
            "observed": values.iter().map(|r| r.0).sum::<i64>(),
            "healthy": values.iter().map(|r| r.1).sum::<i64>()
        }));
    }
    out["providerHistory"] = Value::Array(history);
    Ok(())
}
