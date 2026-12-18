use sqlx::{
    Connection, Executor, SqliteConnection,
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HOUR: i64 = 3_600_000;

pub(crate) async fn prepare(root: &Path) -> sqlx::Result<()> {
    if !super::regular(root, true)? {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(root)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(root)?;
    }
    for name in [
        "activity.sqlite",
        "activity.sqlite-wal",
        "activity.sqlite-shm",
        "activity.sqlite-journal",
    ] {
        super::regular(&root.join(name), false)?;
    }
    let opts = SqliteConnectOptions::new()
        .filename(root.join("activity.sqlite"))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let mut db = SqliteConnection::connect_with(&opts).await?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    migrate(&mut db, now).await?;
    db.close().await
}

async fn migrate(db: &mut SqliteConnection, now: i64) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *tx)
        .await?;
    if version > 1 {
        return Err(sqlx::Error::Protocol(
            "Activity database requires a newer PolyGate version".into(),
        ));
    }
    tx.execute(include_str!("schema/base.sql")).await?;
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('requests')")
        .fetch_all(&mut *tx)
        .await?;
    for (name, migration) in [
        ("fault", include_str!("schema/fault.sql")),
        ("detail", "ALTER TABLE requests ADD COLUMN detail TEXT"),
        ("session", "ALTER TABLE requests ADD COLUMN session TEXT"),
        (
            "accountId",
            "ALTER TABLE requests ADD COLUMN accountId TEXT",
        ),
    ] {
        if !columns.iter().any(|c| c.eq_ignore_ascii_case(name)) {
            tx.execute(migration).await?;
        }
    }
    tx.execute(include_str!("schema/rollups.sql")).await?;
    for (table, seed) in [
        ("usage_daily", include_str!("schema/models.sql")),
        ("usage_keys_daily", include_str!("schema/keys.sql")),
        ("usage_accounts_daily", include_str!("schema/accounts.sql")),
    ] {
        let probe = format!("SELECT 1 FROM {table} LIMIT 1");
        if sqlx::query(&probe)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
        {
            tx.execute(seed).await?;
        }
    }
    if version == 0 {
        sqlx::query(include_str!("schema/hourly.sql"))
            .bind((now / HOUR - 72) * HOUR)
            .execute(&mut *tx)
            .await?;
        tx.execute("PRAGMA user_version=1").await?;
    }
    tx.commit().await
}

#[cfg(test)]
#[path = "database_tests.rs"]
mod tests;
