use sqlx::SqliteConnection;

pub(super) async fn prune(db: &mut SqliteConnection, now: i64) -> sqlx::Result<()> {
    for sql in [
        "DELETE FROM usage_daily WHERE day < ?",
        "DELETE FROM usage_keys_daily WHERE day < ?",
        "DELETE FROM usage_accounts_daily WHERE day < ?",
    ] {
        sqlx::query(sql)
            .bind(now / 86_400_000 - 400)
            .execute(&mut *db)
            .await?;
    }
    sqlx::query("DELETE FROM usage_hourly WHERE hour < ?")
        .bind(now / 3_600_000 - 72)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM requests WHERE time < ?")
        .bind(now - 7 * 86_400_000)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM requests WHERE time <= (SELECT time FROM requests ORDER BY time DESC LIMIT 1 OFFSET 100000)")
        .execute(&mut *db).await?;
    sqlx::query("UPDATE requests SET detail=NULL WHERE detail IS NOT NULL AND status<400 AND id NOT IN (SELECT id FROM requests WHERE detail IS NOT NULL AND status<400 ORDER BY time DESC LIMIT 50)")
        .execute(&mut *db).await?;
    Ok(())
}
