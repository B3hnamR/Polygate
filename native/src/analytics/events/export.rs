use super::{Filter, entry};
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use std::fmt::Write;

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(v) => *v,
        Value::Null => false,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        _ => true,
    }
}

fn padded(s: &str, n: usize) -> String {
    format!(
        "{s}{}",
        " ".repeat(n.saturating_sub(s.encode_utf16().count()))
    )
}

pub async fn download(pool: &SqlitePool, filter: &Filter, ndjson: bool) -> sqlx::Result<String> {
    let mut sql=filter.query(
        "SELECT id,time,level,source,message,detail,strftime('%Y-%m-%dT%H:%M:%fZ',time/1000.0,'unixepoch') stamp",true);
    sql.push(" ORDER BY id ASC LIMIT 50000");
    let mut rows = sql.build().fetch(pool);
    let mut text = String::new();
    while let Some(row) = rows.try_next().await? {
        let item = entry(&row)?;
        if ndjson {
            let _ = writeln!(text, "{item}");
        } else {
            let stamp: String = row.try_get("stamp")?;
            let level = padded(&row.try_get::<String, _>("level")?.to_uppercase(), 5);
            let source = padded(row.try_get("source")?, 10);
            let message: &str = row.try_get("message")?;
            let _ = write!(text, "{stamp}  {level}  {source}  {message}");
            if truthy(&item["detail"]) {
                let _ = write!(text, "  {}", item["detail"]);
            }
            text.push('\n');
        }
    }
    Ok(text)
}
