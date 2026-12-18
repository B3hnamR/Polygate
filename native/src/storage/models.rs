//! Sole desktop writer for the models table. Other activity tables remain in Bun.
use serde::Deserialize;
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::{path::Path, time::Duration};

#[derive(Deserialize)]
pub(crate) struct Batch {
    pub id: u64,
    updates: Vec<(String, String)>,
    removed: Vec<String>,
}

#[derive(Deserialize)]
struct Identity {
    id: String,
}

impl Batch {
    pub async fn commit(self, db: &mut SqliteConnection) -> sqlx::Result<()> {
        // Keep the worker's original JSON, including unknown provider fields.
        for (key, data) in &self.updates {
            if !matches!(serde_json::from_str::<Identity>(data), Ok(row) if row.id == *key) {
                return Err(sqlx::Error::Protocol("Invalid model identity".into()));
            }
        }
        let mut tx = db.begin().await?;
        for (key, data) in self.updates {
            sqlx::query("INSERT OR REPLACE INTO models(id,data) VALUES (?,?)")
                .bind(key)
                .bind(data)
                .execute(&mut *tx)
                .await?;
        }
        for key in self.removed {
            sqlx::query("DELETE FROM models WHERE id=?")
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }
}

pub(crate) async fn snapshot(db: &mut SqliteConnection) -> sqlx::Result<Vec<String>> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT id,data FROM models")
        .fetch_all(db)
        .await?;
    // A corrupt row may be repaired by discovery. Never alias it to a different key.
    Ok(rows
        .into_iter()
        .filter_map(|(key, data)| {
            let row: Identity = serde_json::from_str(&data).ok()?;
            (row.id == key).then_some(data)
        })
        .collect())
}

pub(crate) async fn open(root: &Path) -> sqlx::Result<SqliteConnection> {
    let path = root.join("activity.sqlite");
    if !super::regular(&path, false)? {
        return Err(sqlx::Error::Protocol("Missing activity database".into()));
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .busy_timeout(Duration::from_secs(5));
    SqliteConnection::connect_with(&opts).await
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
