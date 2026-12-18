use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::HashMap;
fn failure_message(raw: &str, status: i64) -> String {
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
fn normalize(msg: &str) -> String {
    let mut number = false;
    let mut out = String::new();
    for c in msg.chars() {
        if c.is_ascii_digit() {
            if !number {
                out.push('#');
            }
            number = true;
        } else {
            out.push(c);
            number = false;
        }
    }
    out
}
pub(super) async fn failures(
    db: &mut SqliteConnection,
    since: i64,
    now: i64,
) -> sqlx::Result<Vec<Value>> {
    let mut keys = HashMap::<(i64, String), usize>::new();
    let mut rows: Vec<Value> = vec![];
    for (status,error,model,time) in sqlx::query_as::<_,(i64,String,String,i64)>("SELECT status,coalesce(error,''),coalesce(model,''),time FROM requests WHERE time>? AND time<=? AND status>=400 AND status<>499 ORDER BY time DESC LIMIT 5000").bind(since).bind(now).fetch_all(db).await?{
  let message=failure_message(&error,status);
  let i=*keys.entry((status,normalize(&message))).or_insert_with(||{
    rows.push(json!({"message":message,"status":status,"count":0,"lastAt":time,"model":model}));rows.len()-1
  });
  rows[i]["count"]=json!(rows[i]["count"].as_i64().unwrap_or(0)+1);
 }
    rows.sort_by_key(|r| std::cmp::Reverse(r["count"].as_i64()));
    rows.truncate(5);
    Ok(rows)
}
