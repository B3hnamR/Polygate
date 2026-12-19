//! Dashboard queries use a read-only pool. Activity writes are serialized separately.
use serde_json::Value;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{path::Path, time::Duration};

const DAY: i64 = 86_400_000;
const MINUTE: i64 = 60_000;
pub async fn open(profile: &Path) -> sqlx::Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(profile.join("state/activity.sqlite"))
        .read_only(true)
        .busy_timeout(Duration::from_secs(3));
    SqlitePoolOptions::new()
        .max_connections(3)
        .connect_with(options)
        .await
}
pub(crate) fn display_name(kind: &str, id: &str, labels: &Value) -> String {
    match kind {
        "key" if id.is_empty() => "No key".into(),
        _ if id.is_empty() => "-".into(),
        "account" | "key" => labels[kind][id]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| {
                if kind == "account" {
                    format!("Account {}", id.chars().take(8).collect::<String>())
                } else {
                    format!("Deleted key {}", id.chars().take(6).collect::<String>())
                }
            }),
        _ => id.to_owned(),
    }
}

mod buckets;
mod daily;
pub(crate) mod events;
mod failures;
mod history;
#[cfg(test)]
mod request_tests;
pub(crate) mod requests;
mod summary;
#[cfg(test)]
mod tests;
pub use daily::usage;
pub use history::history;
pub use summary::summary;

#[cfg(test)]
mod parity;

pub mod prometheus;
pub(crate) mod usage_lookup;
#[cfg(test)]
mod usage_lookup_tests;
mod window;

pub(crate) mod relay;
