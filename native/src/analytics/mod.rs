//! Dashboard queries use a read-only pool. Activity writes are serialized separately.
use serde_json::Value;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{path::Path, time::Duration};

const DAY: i64 = 86_400_000;
#[cfg(test)]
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
pub(crate) fn failure_message(raw: &str, status: i64) -> String {
    let parsed: Value = serde_json::from_str(raw).unwrap_or_default();
    let msg = parsed["error"]["message"]
        .as_str()
        .or(parsed["message"].as_str())
        .or(parsed["error"].as_str())
        .unwrap_or(raw);
    let short: String = msg
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    if short.is_empty() {
        format!("HTTP {status}")
    } else {
        short
    }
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

#[cfg(test)]
mod buckets;
mod daily;
#[cfg(test)]
pub(crate) mod events;
#[cfg(test)]
mod failures;
#[cfg(test)]
mod history;
#[cfg(test)]
mod request_tests;
pub(crate) mod requests;
#[cfg(test)]
mod summary;
#[cfg(test)]
mod tests;
pub use daily::usage;
#[cfg(test)]
pub use history::history;
#[cfg(test)]
pub use summary::summary;

#[cfg(test)]
mod parity;

#[cfg(test)]
pub mod prometheus;
#[cfg(test)]
pub(crate) mod usage_lookup;
#[cfg(test)]
mod usage_lookup_tests;
#[cfg(test)]
mod window;

#[cfg(test)]
pub(crate) mod relay;
