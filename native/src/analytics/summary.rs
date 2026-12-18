use super::buckets::buckets;
use super::failures::failures;
use crate::analytics::display_name;
use serde_json::{Value, json};
use sqlx::SqlitePool;
pub(super) const HOUR: i64 = 3_600_000;
pub(super) fn avg(total: i64, count: i64) -> i64 {
    if count > 0 {
        (total as f64 / count as f64).round() as i64
    } else {
        0
    }
}

pub async fn summary(
    pool: &SqlitePool,
    hours: i64,
    now: i64,
    labels: &Value,
) -> sqlx::Result<Value> {
    let since = now - hours * HOUR;
    let mut tx = pool.begin().await?;
    let super::window::Window {
        n,
        errors,
        input,
        output,
        ms,
        hourly,
        rpm,
        tpm,
        p50,
        p95,
        p99,
    } = super::window::window(&mut tx, hours, now).await?;
    let previous: i64 = buckets(&mut tx, since - hours * HOUR, since, hours, false)
        .await?
        .iter()
        .map(|b| b.1)
        .sum();
    let (tokens, duration) =
        sqlx::query_as::<_, (i64, i64)>(include_str!("queries/throughput.sql"))
            .bind(since)
            .bind(now)
            .fetch_one(&mut *tx)
            .await?;
    let mut out = json!({
        "rangeHours": hours,
        "uptimeSeconds": labels["uptimeSeconds"],
        "requests": n,
        "errors": errors,
        "successRate": (n > 0).then(|| avg((n - errors) * 1000, n) as f64 / 10.0),
        "inputTokens": input,
        "outputTokens": output,
        "avgMs": avg(ms,n),
        "p50": p50,
        "p95": p95,
        "p99": p99,
        "rpm": rpm,
        "tpm": tpm,
        "tokensPerSecond": avg(tokens*10000,duration)as f64/10.,
        "previousRequests": previous,
        "hourly": hourly,
        "keys": labels["keys"],
        "failures": failures(&mut tx,since,now).await?
    });
    for (target, column, limit) in [
        ("byModel", "model", 12),
        ("byProvider", "provider", 60),
        ("byRoute", "route", 12),
        ("byKey", "keyId", 8),
        ("byAccount", "accountId", 12),
    ] {
        let extra = if column == "accountId" {
            " AND accountId<>''"
        } else {
            ""
        };
        let sql = format!(
            "SELECT coalesce({column},''),COUNT(*) n,SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),coalesce(SUM(input+output),0),coalesce(AVG(ms),0.0) FROM requests WHERE time>? AND time<=? {extra} GROUP BY {column} ORDER BY n DESC LIMIT {limit}"
        );
        let mut groups = vec![];
        for (id, count, failed, tokens, latency) in
            sqlx::query_as::<_, (String, i64, i64, i64, f64)>(&sql)
                .bind(since)
                .bind(now)
                .fetch_all(&mut *tx)
                .await?
        {
            let mut item = json!({"requests":count});
            if column != "keyId" {
                item["errors"] = json!(failed);
                item["avgMs"] = json!(latency.round() as i64);
            }
            if column != "route" {
                item["tokens"] = json!(tokens);
            }
            match column {
                "keyId" => item["name"] = json!(display_name("key", &id, labels)),
                "accountId" => {
                    item["name"] = json!(display_name("account", &id, labels));
                    item[column] = json!(id);
                }
                "route" if id.is_empty() => item[column] = json!("-"),
                _ => item[column] = json!(id),
            }
            groups.push(item);
        }
        out[target] = Value::Array(groups);
    }
    let statuses = sqlx::query_as::<_, (i64, i64)>(include_str!("queries/statuses.sql"))
        .bind(since)
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
    out["byStatus"] = Value::Array(
        statuses
            .into_iter()
            .map(|(status, n)| json!({"status":status,"requests":n}))
            .collect(),
    );
    let links = sqlx::query_as::<_, (String, String, i64)>(include_str!("queries/links.sql"))
        .bind(since)
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
    out["byLink"] = Value::Array(
        links
            .into_iter()
            .map(|(p, r, n)| json!({"provider":p,"route":r,"requests":n}))
            .collect(),
    );
    tx.commit().await?;
    Ok(out)
}
