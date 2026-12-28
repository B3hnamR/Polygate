//! Daily relay outcomes survive pruning of short-lived request details.
use serde_json::Value;
use sqlx::{SqliteConnection, SqlitePool};

pub(super) fn attempts(detail: Option<&Value>) -> Vec<(String, &'static str)> {
    detail
        .and_then(|d| d["attempts"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|a| {
            if a["relay"] != true || a["newLimit"] == false {
                return None;
            }
            let id = a["route"].as_str()?;
            let platform = a["platformStatus"].as_u64();
            let status = platform.or_else(|| a.pointer("/response/status")?.as_u64())?;
            let outcome = match status {
                499 => return None,
                200..=299 => "ok",
                300..=399 => "redirected",
                401 | 403 => "refused",
                429 if platform.is_none() => "used_up",
                _ => "failed",
            };
            Some((id.to_owned(), outcome))
        })
        .collect()
}

pub(super) async fn store(
    db: &mut SqliteConnection,
    day: i64,
    rows: Vec<(String, &'static str)>,
) -> sqlx::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    for (id, outcome) in rows {
        sqlx::query(
            "INSERT INTO route_outcomes(day,route,outcome,n) VALUES (?,?,?,1)
                     ON CONFLICT(day,route,outcome) DO UPDATE SET n=n+1",
        )
        .bind(day)
        .bind(id)
        .bind(outcome)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("DELETE FROM route_outcomes WHERE day < ?")
        .bind(day - 90)
        .execute(db)
        .await?;
    Ok(())
}

pub(super) type Daily = (i64, String, String, i64);
pub(super) async fn daily(db: &SqlitePool, now: u64, days: u64) -> sqlx::Result<Vec<Daily>> {
    let today = (now / 86_400_000) as i64;
    sqlx::query_as(
        "SELECT day,route,outcome,n FROM route_outcomes WHERE day BETWEEN ? AND ? AND n>0",
    )
    .bind(today + 1 - days.clamp(1, 90) as i64)
    .bind(today)
    .fetch_all(db)
    .await
}

pub(super) fn verdict(ok: u64, bad: u64, limits: u64, days: u64) -> (&'static str, &'static str) {
    match () {
        _ if ok == 0 && bad == 0 && limits == 0 => {
            ("neutral", "Nothing has gone through it in this period.")
        }
        _ if ok == 0 && bad >= 5 && days >= 2 => (
            "bad",
            "It has never worked in this period. Check the deployment and region.",
        ),
        _ if ok == 0 && bad >= 3 => (
            "warn",
            "Nothing has worked through it yet. Check the relay settings.",
        ),
        _ if ok == 0 && limits > 0 && bad == 0 => (
            "neutral",
            "Provider limit/access errors only. These do not prove the relay failed.",
        ),
        _ if bad > ok => ("warn", "It fails more often than it works."),
        _ => ("good", "Working normally"),
    }
}

pub(super) fn region(name: &str) -> &str {
    let mut parts = name.split_whitespace();
    if parts.next().is_none() || parts.next() != Some("relay") {
        return "";
    }
    let Some(region) = parts.next() else {
        return "";
    };
    let bytes = region.as_bytes();
    if bytes.len() == 4
        && bytes[..3].iter().all(u8::is_ascii_lowercase)
        && bytes[3].is_ascii_digit()
    {
        region
    } else {
        ""
    }
}
