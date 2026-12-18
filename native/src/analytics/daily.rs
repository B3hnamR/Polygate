use super::{DAY, display_name};
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection, SqlitePool};

async fn ranking(
    db: &mut SqliteConnection,
    kind: &str,
    first: i64,
    days: usize,
    labels: &Value,
) -> sqlx::Result<Value> {
    let table = match kind {
        "key" => "usage_keys_daily",
        "account" => "usage_accounts_daily",
        "model" | "route" => "usage_daily",
        _ => unreachable!(),
    };
    // Both identifiers are selected exclusively from the constants above.
    let sql = format!(
        "SELECT {kind} name, SUM(requests) n,SUM(errors) errors,SUM(input+output) tokens,SUM(ms) ms FROM {table} WHERE day>=? GROUP BY {kind} ORDER BY n DESC LIMIT 10"
    );
    let detail =
        format!("SELECT day,SUM(requests) FROM {table} WHERE day>=? AND {kind}=? GROUP BY day");
    let mut results = vec![];
    for r in sqlx::query(&sql).bind(first).fetch_all(&mut *db).await? {
        let id: &str = r.try_get("name")?;
        let requests: i64 = r.try_get("n")?;
        let ms: i64 = r.try_get("ms")?;
        let mut daily = vec![0i64; days];
        for (day, n) in sqlx::query_as::<_, (i64, i64)>(&detail)
            .bind(first)
            .bind(id)
            .fetch_all(&mut *db)
            .await?
        {
            if let Some(slot) = daily.get_mut((day - first) as usize) {
                *slot = n;
            }
        }
        let avg = if requests > 0 {
            (ms as f64 / requests as f64).round() as i64
        } else {
            0
        };
        results.push(json!({
            "name": display_name(kind,id,labels),
            "requests": requests,
            "errors": r.try_get::<i64,_>("errors")?,
            "tokens": r.try_get::<i64,_>("tokens")?,
            "avgMs": avg,
            "daily": daily
        }));
    }
    Ok(Value::Array(results))
}

pub async fn usage(
    pool: &SqlitePool,
    days: usize,
    now: i64,
    labels: &Value,
) -> sqlx::Result<Value> {
    let days = if matches!(days, 7 | 30 | 90 | 365) {
        days
    } else {
        30
    };
    let first = now / DAY - days as i64 + 1;
    let mut tx = pool.begin().await?;
    let mut daily = vec![[0i64; 4]; days];
    for (day, requests, errors, input, output) in
        sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(include_str!("queries/usage.sql"))
            .bind(first)
            .fetch_all(&mut *tx)
            .await?
    {
        if let Some(slot) = daily.get_mut((day - first) as usize) {
            *slot = [requests, errors, input, output]
        }
    }
    let (mut totals, mut active, mut peak, mut busiest) = ([0i64; 4], 0, 0, 0);
    let rows: Vec<Value> = daily
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let day = (first + i as i64) * DAY;
            for (sum, n) in totals.iter_mut().zip(row) {
                *sum += n;
            }
            if row[0] > 0 {
                active += 1
            }
            if row[0] > peak {
                peak = row[0];
                busiest = day;
            }
            json!({"day":day,"requests":row[0],"errors":row[1],"input":row[2],"output":row[3]})
        })
        .collect();
    let mut out = json!({
        "days": days,
        "daily": rows,
        "totals": {
            "requests": totals[0],
            "errors": totals[1],
            "input": totals[2],
            "output": totals[3],
            "activeDays": active,
            "busiestDay": busiest,
            "busiestRequests": peak
        }
    });
    for kind in ["model", "route", "key", "account"] {
        out[format!("{kind}s")] = ranking(&mut tx, kind, first, days, labels).await?;
    }
    tx.commit().await?;
    Ok(out)
}
