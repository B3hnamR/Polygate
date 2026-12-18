use super::summary::HOUR;
use sqlx::SqliteConnection;

type Bucket = (i64, i64, i64, i64, i64, i64);

pub(super) async fn buckets(
    db: &mut SqliteConnection,
    since: i64,
    until: i64,
    hours: i64,
    live: bool,
) -> sqlx::Result<Vec<Bucket>> {
    if hours != 24 {
        let step = if hours == 1 { 300_000 } else { 900_000 };
        return sqlx::query_as(include_str!("queries/intervals.sql"))
            .bind(step)
            .bind(since)
            .bind(until)
            .fetch_all(db)
            .await;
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
    sqlx::query_as(include_str!("queries/hours.sql"))
        .bind(first)
        .bind(end)
        .bind(since)
        .bind(first * HOUR)
        .bind(end * HOUR)
        .bind(until)
        .fetch_all(db)
        .await
}
