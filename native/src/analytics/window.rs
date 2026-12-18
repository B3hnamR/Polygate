use super::{
    buckets::buckets,
    summary::{HOUR, avg},
};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

pub(super) struct Window {
    pub n: i64,
    pub errors: i64,
    pub input: i64,
    pub output: i64,
    pub ms: i64,
    pub hourly: Vec<Value>,
    pub rpm: i64,
    pub tpm: i64,
    pub p50: i64,
    pub p95: i64,
    pub p99: i64,
}

pub(super) async fn window(
    tx: &mut SqliteConnection,
    hours: i64,
    now: i64,
) -> sqlx::Result<Window> {
    let since = now - hours * HOUR;
    let windows = buckets(tx, since, now, hours, true).await?;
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

    Ok(Window {
        n,
        errors,
        input,
        output,
        ms,
        hourly,
        rpm,
        tpm,
        p50: percentile(50),
        p95: percentile(95),
        p99: percentile(99),
    })
}
