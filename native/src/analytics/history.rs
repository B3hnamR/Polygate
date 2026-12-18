use super::MINUTE;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::collections::BTreeMap;
pub async fn history(pool: &SqlitePool, now: i64, out: &mut Value) -> sqlx::Result<()> {
    let end = now / MINUTE;
    let start = end - 1439;
    let mut tx = pool.begin().await?;
    let mut performance: Vec<Value> = (end - 29..=end)
        .map(|t| json!({"time":t*MINUTE,"requests":0,"latency":null,"speed":null}))
        .collect();
    for (slot,n,latency,tokens,ms) in sqlx::query_as::<_,(i64,i64,f64,i64,i64)>("SELECT time/60000 slot, COUNT(*), COALESCE(AVG(ms),0.0), SUM(CASE WHEN output>0 AND ms>0 THEN output ELSE 0 END), SUM(CASE WHEN output>0 AND ms>0 THEN ms ELSE 0 END) FROM requests WHERE time>=? AND time<=? AND status BETWEEN 200 AND 299 GROUP BY slot").bind((end-29)*MINUTE).bind(now).fetch_all(&mut *tx).await?{
  let speed=(ms>0).then(||(tokens as f64*10000./ms as f64).round()/10.);
  performance[(slot-end+29)as usize]=json!({"time":slot*MINUTE,"requests":n,"latency":latency.round() as i64,"speed":speed});
 }
    let mut providers = BTreeMap::<String, [(i64, i64); 24]>::new();
    for (id,hour,observed,healthy) in sqlx::query_as::<_,(String,i64,i64,i64)>("SELECT provider,(minute-?)/60 slot, COUNT(*),SUM(up) FROM (SELECT provider,time/60000 minute,MAX(CASE WHEN status BETWEEN 200 AND 299 THEN 1 ELSE 0 END) up FROM requests WHERE time>=? AND time<=? AND provider<>'' AND status<>499 AND (status BETWEEN 200 AND 299 OR fault=1) GROUP BY provider,minute) GROUP BY provider,slot").bind(start).bind(start*MINUTE).bind(now).fetch_all(&mut *tx).await?{
   providers.entry(id).or_default()[hour as usize]=(observed,healthy);
 }
    tx.commit().await?;
    out["performance"] = Value::Array(performance);
    out["providerHistory"]=Value::Array(providers.into_iter().map(|(provider,values)|{
  let hours:Vec<Value>=values.iter().enumerate().map(|(i,(observed,healthy))|json!({"time":(start+i as i64*60)*MINUTE,"observed":observed,"healthy":healthy})).collect();
  json!({"provider":provider,"hours":hours,"observed":values.iter().map(|r|r.0).sum::<i64>(),"healthy":values.iter().map(|r|r.1).sum::<i64>()})
 }).collect());
    Ok(())
}
