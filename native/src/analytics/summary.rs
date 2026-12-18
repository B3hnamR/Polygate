use super::failures::failures;
use crate::analytics::display_name;
use serde_json::{Value, json};
use sqlx::{SqliteConnection, SqlitePool};
pub(super) const HOUR: i64 = 3_600_000;
type Bucket = (i64, i64, i64, i64, i64, i64);

async fn buckets(
    db: &mut SqliteConnection,
    since: i64,
    until: i64,
    hours: i64,
    live: bool,
) -> sqlx::Result<Vec<Bucket>> {
    if hours != 24 {
        let step = if hours == 1 { 300_000 } else { 900_000 };
        return sqlx::query_as("SELECT (time/?1)*?1 h,COUNT(*),SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),COALESCE(SUM(input),0),COALESCE(SUM(output),0),COALESCE(SUM(ms),0) FROM requests WHERE time>?2 AND time<=?3 GROUP BY time/?1 ORDER BY h").bind(step).bind(since).bind(until).fetch_all(db).await;
    }
    // Full rollups survive request pruning. Only scan detail on partial boundaries.
    let first = since / HOUR + 1;
    let mut end = (until + 1) / HOUR;
    if live
        && (until + 1) % HOUR != 0
        && sqlx::query_scalar::<_, i64>("SELECT 1 FROM requests WHERE time>? AND time<? LIMIT 1")
            .bind(until)
            .bind((end + 1) * HOUR)
            .fetch_optional(&mut *db)
            .await?
            .is_none()
    {
        end += 1;
    }
    sqlx::query_as("SELECT hour*3600000 AS stamp,requests,errors,input,output,ms FROM usage_hourly WHERE hour>=? AND hour<?
 UNION ALL SELECT time/3600000*3600000,COUNT(*),SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),COALESCE(SUM(input),0),COALESCE(SUM(output),0),COALESCE(SUM(ms),0) FROM requests WHERE (time>? AND time<?) OR (time>=? AND time<=?) GROUP BY time/3600000 ORDER BY stamp")
 .bind(first).bind(end).bind(since).bind(first*HOUR).bind(end*HOUR).bind(until).fetch_all(db).await
}
fn avg(total: i64, count: i64) -> i64 {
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
    let windows = buckets(&mut tx, since, now, hours, true).await?;
    let (mut n, mut errors, mut input, mut output, mut ms) = (0, 0, 0, 0, 0);
    let mut hourly = vec![];
    for (hour, count, failed, prompt, answer, t) in windows {
        n += count;
        errors += failed;
        input += prompt;
        output += answer;
        ms += t;
        hourly.push(json!({"hour":hour,"requests":count,"errors":failed,"tokens":prompt+answer,"avgMs":avg(t,count)}));
    }
    let previous: i64 = buckets(&mut tx, since - hours * HOUR, since, hours, false)
        .await?
        .iter()
        .map(|b| b.1)
        .sum();
    let latencies = sqlx::query_scalar::<_, i64>(
        "SELECT coalesce(ms,0) FROM requests WHERE time>? AND time<=? AND status<400 ORDER BY ms",
    )
    .bind(since)
    .bind(now)
    .fetch_all(&mut *tx)
    .await?;
    let percentile = |p: usize| {
        latencies
            .get(latencies.len() * p / 100)
            .copied()
            .unwrap_or(0)
    };
    let (rpm, tpm) = sqlx::query_as::<_, (i64, i64)>(
        "SELECT COUNT(*),coalesce(SUM(input+output),0) FROM requests WHERE time>? AND time<=?",
    )
    .bind(now - 60000)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    let (tokens,duration)=sqlx::query_as::<_,(i64,i64)>("SELECT coalesce(SUM(output),0),coalesce(SUM(ms),0) FROM requests WHERE time>? AND time<=? AND status<400 AND output>0").bind(since).bind(now).fetch_one(&mut *tx).await?;
    let mut out = json!({"rangeHours":hours,"uptimeSeconds":labels["uptimeSeconds"],"requests":n,"errors":errors,"successRate":(n>0).then(||avg((n-errors)*1000,n)as f64/10.),"inputTokens":input,"outputTokens":output,"avgMs":avg(ms,n),"p50":percentile(50),"p95":percentile(95),"p99":percentile(99),"rpm":rpm,"tpm":tpm,"tokensPerSecond":avg(tokens*10000,duration)as f64/10.,"previousRequests":previous,"hourly":hourly,"keys":labels["keys"],"failures":failures(&mut tx,since,now).await?});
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
    let statuses=sqlx::query_as::<_,(i64,i64)>("SELECT status,COUNT(*) n FROM requests WHERE time>? AND time<=? GROUP BY status ORDER BY n DESC LIMIT 8").bind(since).bind(now).fetch_all(&mut *tx).await?;
    out["byStatus"] = Value::Array(
        statuses
            .into_iter()
            .map(|(status, n)| json!({"status":status,"requests":n}))
            .collect(),
    );
    let links=sqlx::query_as::<_,(String,String,i64)>("SELECT coalesce(provider,''),route,COUNT(*) FROM requests WHERE time>? AND time<=? AND route<>'' GROUP BY provider,route LIMIT 500").bind(since).bind(now).fetch_all(&mut *tx).await?;
    out["byLink"] = Value::Array(
        links
            .into_iter()
            .map(|(p, r, n)| json!({"provider":p,"route":r,"requests":n}))
            .collect(),
    );
    tx.commit().await?;
    Ok(out)
}
