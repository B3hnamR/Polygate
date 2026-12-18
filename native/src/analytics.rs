//! Dashboard queries use a read-only pool. The worker remains the sole DB writer.
use serde_json::{Value, json};
use sqlx::{
    Row, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{collections::BTreeMap, path::Path, time::Duration};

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
async fn ranking(
    db: &mut SqliteConnection,
    kind: &str,
    first: i64,
    days: usize,
    labels: &Value,
) -> sqlx::Result<Value> {
    let table = match kind {
        "key" => "usage_keys_daily",
        "account" => "usage_accounts_daily",
        "model" | "route" => "usage_daily",
        _ => unreachable!(),
    };
    // Both identifiers are selected exclusively from the constants above.
    let sql = format!(
        "SELECT {kind} name, SUM(requests) n,SUM(errors) errors,SUM(input+output) tokens,SUM(ms) ms FROM {table} WHERE day>=? GROUP BY {kind} ORDER BY n DESC LIMIT 10"
    );
    let detail =
        format!("SELECT day,SUM(requests) FROM {table} WHERE day>=? AND {kind}=? GROUP BY day");
    let mut results = vec![];
    for r in sqlx::query(&sql).bind(first).fetch_all(&mut *db).await? {
        let id: &str = r.try_get("name")?;
        let requests: i64 = r.try_get("n")?;
        let ms: i64 = r.try_get("ms")?;
        let mut daily = vec![0i64; days];
        for (day, n) in sqlx::query_as::<_, (i64, i64)>(&detail)
            .bind(first)
            .bind(id)
            .fetch_all(&mut *db)
            .await?
        {
            if let Some(slot) = daily.get_mut((day - first) as usize) {
                *slot = n;
            }
        }
        let avg = if requests > 0 {
            (ms as f64 / requests as f64).round() as i64
        } else {
            0
        };
        results.push(json!({"name":display_name(kind,id,labels),"requests":requests,"errors":r.try_get::<i64,_>("errors")?,"tokens":r.try_get::<i64,_>("tokens")?,"avgMs":avg,"daily":daily}));
    }
    Ok(Value::Array(results))
}
pub async fn usage(
    pool: &SqlitePool,
    days: usize,
    now: i64,
    labels: &Value,
) -> sqlx::Result<Value> {
    let days = if matches!(days, 7 | 30 | 90 | 365) {
        days
    } else {
        30
    };
    let first = now / DAY - days as i64 + 1;
    let mut tx = pool.begin().await?;
    let mut daily = vec![[0i64; 4]; days];
    for (day,a,b,c,d) in sqlx::query_as::<_,(i64,i64,i64,i64,i64)>("SELECT day,SUM(requests),SUM(errors),SUM(input),SUM(output) FROM usage_daily WHERE day>=? GROUP BY day").bind(first).fetch_all(&mut *tx).await?{
   if let Some(slot)=daily.get_mut((day-first)as usize){*slot=[a,b,c,d]}
 }
    let (mut totals, mut active, mut peak, mut busiest) = ([0i64; 4], 0, 0, 0);
    let rows: Vec<Value> = daily
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let day = (first + i as i64) * DAY;
            for (sum, n) in totals.iter_mut().zip(row) {
                *sum += n;
            }
            if row[0] > 0 {
                active += 1
            }
            if row[0] > peak {
                peak = row[0];
                busiest = day;
            }
            json!({"day":day,"requests":row[0],"errors":row[1],"input":row[2],"output":row[3]})
        })
        .collect();
    let mut out = json!({"days":days,"daily":rows,"totals":{"requests":totals[0],"errors":totals[1],"input":totals[2],"output":totals[3],"activeDays":active,"busiestDay":busiest,"busiestRequests":peak}});
    for kind in ["model", "route", "key", "account"] {
        out[format!("{kind}s")] = ranking(&mut tx, kind, first, days, labels).await?;
    }
    tx.commit().await?;
    Ok(out)
}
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
#[cfg(test)]
mod tests {
    use super::*;
    async fn fixture() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql("CREATE TABLE requests(time INTEGER, provider TEXT, ms INTEGER, output INTEGER, status INTEGER, fault INTEGER);
   CREATE TABLE usage_daily(day INTEGER,model TEXT,route TEXT,requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
   CREATE TABLE usage_keys_daily(day INTEGER,key TEXT,requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
   CREATE TABLE usage_accounts_daily(day INTEGER,account TEXT,requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);").execute(&pool).await.unwrap();
        pool
    }
    #[tokio::test]
    async fn usage_windows_labels_and_ties() {
        let pool = fixture().await;
        sqlx::raw_sql("INSERT INTO usage_daily VALUES (4,'old','',99,0,0,0,0),(5,'a','direct',2,1,1,2,11),(11,'a','direct',2,0,3,4,19);
   INSERT INTO usage_keys_daily VALUES(11,'abcdefg',2,0,3,4,19);
   INSERT INTO usage_accounts_daily VALUES(11,'uid',2,0,3,4,19);").execute(&pool).await.unwrap();
        let data = usage(&pool, 7, 11 * DAY, &json!({"account":{"uid":"Display"}}))
            .await
            .unwrap();
        assert_eq!(data["models"][0]["daily"], json!([2, 0, 0, 0, 0, 0, 2]));
        assert_eq!(data["routes"][0]["avgMs"], 8);
        assert_eq!(
            data["totals"],
            json!({"requests":4,"errors":1,"input":4,"output":6,"activeDays":2,"busiestDay":5*DAY,"busiestRequests":2})
        );
        assert_eq!(data["accounts"][0]["name"], "Display");
        assert_eq!(data["keys"][0]["name"], "Deleted key abcdef");
        assert_eq!(
            usage(&pool, 3, 11 * DAY, &Value::Null).await.unwrap()["days"],
            30
        );
    }
    #[tokio::test]
    async fn canceled_requests_do_not_count_and_success_wins_per_minute() {
        let pool = fixture().await;
        sqlx::raw_sql("INSERT INTO requests VALUES(86400000,'a',20,0,500,1),(86400000,'a',500,10,200,0),(86400000,'a',0,0,200,0),(86400000,'b',10,0,499,1),(86340000,'a',400,0,502,1),(86400001,'b',1,1,200,0);").execute(&pool).await.unwrap();
        let mut out = json!({});
        history(&pool, DAY, &mut out).await.unwrap();
        assert_eq!(
            out["performance"][29],
            json!({"time":DAY,"requests":2,"speed":20.0,"latency":250})
        );
        assert!(out["performance"][28]["speed"].is_null());
        assert_eq!(out["providerHistory"].as_array().unwrap().len(), 1);
        assert_eq!(out["providerHistory"][0]["observed"], 2);
        assert_eq!(out["providerHistory"][0]["healthy"], 1);
    }
}
