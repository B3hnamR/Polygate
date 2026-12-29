use super::summary::HOUR;
use super::*;
use serde_json::json;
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
#[tokio::test]
async fn summary_preserves_time_bounds_percentiles_and_failure_groups() {
    let db = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TABLE requests(time INTEGER,model TEXT,provider TEXT,route TEXT,status INTEGER,ms INTEGER,input INTEGER,output INTEGER,error TEXT,keyId TEXT,accountId TEXT);
 CREATE TABLE usage_hourly(hour INTEGER, requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
 INSERT INTO requests VALUES
 (176400000,'x','p','direct',200,80,2,4,'','k','a'),
 (179960000,'x','p','direct',200,20,2,4,'','k','a'),
 (179970000,'x','p','direct',503,10,0,0,'Retry 60','k','a'),
 (179980000,'x','p','direct',503,10,0,0,'Retry 15','k','a'),
 (179990000,'x','p','direct',499,10,0,0,'Canceled','k','a'),
 (180000000,'x','p','direct',200,30,1,1,'','k','a');
 INSERT INTO usage_hourly VALUES (49,5,3,2,4,130),(50,1,0,1,1,30);").execute(&db).await.unwrap();
    let labels = json!({"key":{"k":"client"},"account":{"a":"person"},"keys":[],"uptimeSeconds":2});
    let report = summary(&db, 1, 50 * HOUR, &labels).await.unwrap();
    assert_eq!(report["requests"], 5);
    assert_eq!(report["previousRequests"], 1);
    assert_eq!(report["p50"], 30);
    assert_eq!(report["successRate"], 40.);
    assert_eq!(report["tokensPerSecond"], 100.);
    assert_eq!(report["byAccount"][0]["name"], "person");
    assert_eq!(report["byKey"][0]["name"], "client");
    assert_eq!(report["failures"].as_array().unwrap().len(), 1);
    assert_eq!(report["failures"][0]["count"], 2);
    let day = summary(&db, 24, 50 * HOUR, &labels).await.unwrap();
    assert_eq!(day["requests"], 6);
    assert_eq!(day["hourly"][1]["hour"], 50 * HOUR);
}

#[tokio::test]
async fn performance_weights_tokens_by_time_and_omits_empty_minutes() {
    let db = fixture().await;
    let now = 1_800_000_000_000_i64;
    for (ago, status, ms, output) in [
        (0, 200, 1000, 20),
        (0, 200, 3000, 20),
        (0, 500, 7000, 100),
        (60000, 200, 50, 0),
        (-1, 200, 1, 1),
        (1800000, 200, 1, 1),
    ] {
        sqlx::query("INSERT INTO requests VALUES(?,'m',?,?,?,0)")
            .bind(now - ago)
            .bind(ms)
            .bind(output)
            .bind(status)
            .execute(&db)
            .await
            .unwrap();
    }
    let mut out = json!({});
    history(&db, now, &mut out).await.unwrap();
    let rows = out["performance"].as_array().unwrap();
    assert_eq!(rows.len(), 30);
    assert_eq!(
        rows[29],
        json!({"time":now,"requests":2,"latency":2000,"speed":10.0})
    );
    assert_eq!(
        rows[28],
        json!({"time":now-MINUTE,"requests":1,"latency":50,"speed":null})
    );
    assert_eq!(
        rows[0],
        json!({"time":now-29*MINUTE,"requests":0,"latency":null,"speed":null})
    );
}

#[tokio::test]
async fn uptime_uses_observed_minutes_and_separates_provider_failures() {
    let db = fixture().await;
    let now = 1_800_000_000_000_i64;
    for (ago, status, fault, provider) in [
        (0_i64, 200, 0, "a"),
        (0, 503, 1, "a"),
        (1, 499, 1, "a"),
        (2, 429, 0, "a"),
        (60, 502, 1, "a"),
        (1439, 200, 0, "a"),
        (1440, 200, 0, "a"),
        (0, 503, 1, "b"),
    ] {
        sqlx::query("INSERT INTO requests VALUES(?,?,50,0,?,?)")
            .bind(now - ago * MINUTE)
            .bind(provider)
            .bind(status)
            .bind(fault)
            .execute(&db)
            .await
            .unwrap();
    }
    let mut out = json!({});
    history(&db, now, &mut out).await.unwrap();
    let a = &out["providerHistory"][0];
    let b = &out["providerHistory"][1];
    assert_eq!(a["provider"], "a");
    assert_eq!(a["healthy"], 2);
    assert_eq!(a["observed"], 3);
    assert_eq!(a["hours"].as_array().unwrap().len(), 24);
    for (i, healthy) in [(0, 1), (22, 0), (23, 1)] {
        assert_eq!(a["hours"][i]["healthy"], healthy);
        assert_eq!(a["hours"][i]["observed"], 1);
    }
    assert_eq!(b["provider"], "b");
    assert_eq!(b["healthy"], 0);
    assert_eq!(b["observed"], 1);
}

#[path = "window_cases.rs"]
mod window_cases;
