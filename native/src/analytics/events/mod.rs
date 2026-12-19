mod export;
mod filter;
pub use export::download;
pub use filter::Filter;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool, sqlite::SqliteRow};

fn entry(row: &SqliteRow) -> sqlx::Result<Value> {
    let detail = match row.try_get::<Option<String>, _>("detail")? {
        Some(text) if !text.is_empty() => {
            serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text))
        }
        _ => Value::Null,
    };
    Ok(json!({
        "id":row.try_get::<i64,_>("id")?,
        "time":row.try_get::<i64,_>("time")?,
        "level":row.try_get::<String,_>("level")?,
        "source":row.try_get::<String,_>("source")?,
        "message":row.try_get::<String,_>("message")?,
        "detail":detail,
    }))
}

// Keep page, totals and filter counts on a single read snapshot.
pub async fn page(pool: &SqlitePool, f: &Filter) -> sqlx::Result<Value> {
    let mut tx = pool.begin().await?;
    let rows = f.page().build().fetch_all(&mut *tx).await?;
    let more = !f.live() && rows.len() > f.limit();
    let mut entries = rows
        .iter()
        .take(f.limit())
        .map(entry)
        .collect::<sqlx::Result<Vec<_>>>()?;
    if f.live() {
        entries.reverse();
    }
    let mut levels = json!({});
    for row in f
        .query("SELECT level, COUNT(*) n", false)
        .push(" GROUP BY level")
        .build()
        .fetch_all(&mut *tx)
        .await?
    {
        let level: String = row.try_get("level")?;
        levels[level] = Value::from(row.try_get::<i64, _>("n")?);
    }
    let mut sources = Vec::new();
    for row in f
        .query("SELECT source, COUNT(*) n", false)
        .push(" GROUP BY source ORDER BY n DESC")
        .build()
        .fetch_all(&mut *tx)
        .await?
    {
        sources.push(
            json!({"source":row.try_get::<String,_>("source")?,"count":row.try_get::<i64,_>("n")?}),
        );
    }
    let total: i64 = f
        .query("SELECT COUNT(*)", true)
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(json!({"entries":entries,"more":more,"levels":levels,"sources":sources,"total":total}))
}

#[cfg(test)]
mod tests;

pub(crate) async fn recent(pool: &SqlitePool, filter: &Filter) -> sqlx::Result<Value> {
    let rows = filter.page().build().fetch_all(pool).await?;
    rows.iter()
        .take(filter.limit())
        .map(entry)
        .collect::<sqlx::Result<Vec<_>>>()
        .map(Value::Array)
}
