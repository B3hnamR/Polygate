use super::*;
async fn db() -> SqlitePool {
    let db = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../storage/schema/base.sql"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql("ALTER TABLE requests ADD COLUMN accountId TEXT; ALTER TABLE requests ADD COLUMN session TEXT")
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../storage/schema/rollups.sql"))
        .execute(&db)
        .await
        .unwrap();
    db
}
async fn row(
    db: &SqlitePool,
    t: i64,
    provider: &str,
    route: &str,
    status: i64,
    err: &str,
    ms: i64,
) {
    sqlx::query("INSERT INTO requests(id,time,provider,model,route,status,error,ms,input,output,keyId) VALUES(?, ?, ?, 'm', ?, ?, ?, ?, 1, 2, '')")
    .bind(t.to_string()).bind(t).bind(provider).bind(route).bind(status).bind(err).bind(ms).execute(db).await.unwrap();
}
async fn roll(db: &SqlitePool) {
    sqlx::query(include_str!("../storage/schema/hourly.sql"))
        .bind(0i64)
        .execute(db)
        .await
        .unwrap();
}
#[tokio::test]
async fn exact_cutoff_excludes_future_detail_and_groups_by_route() {
    let db = db().await;
    let now = 80 * HOUR;
    let cutoff = now - DAY;
    for t in [cutoff, cutoff + 1, cutoff + HOUR, now, now + 1] {
        row(
            &db,
            t,
            "m",
            if t == now { "Exit B" } else { "Exit A" },
            if t == cutoff + 1 { 500 } else { 200 },
            "",
            10,
        )
        .await;
    }
    roll(&db).await;
    let m = summary(&db, 24, now, &json!({})).await.unwrap();
    assert_eq!(m["requests"], 3);
    assert_eq!(m["previousRequests"], 1);
    assert_eq!(m["hourly"].as_array().unwrap().len(), 3);
    for (i, t) in [cutoff, cutoff + HOUR, now].iter().enumerate() {
        assert_eq!(m["hourly"][i]["hour"], *t);
        assert_eq!(m["hourly"][i]["requests"], 1);
    }
    assert_eq!(m["byRoute"][0]["route"], "Exit A");
    assert_eq!(m["byRoute"][0]["requests"], 2);
    assert_eq!(m["byRoute"][0]["errors"], 1);
    assert_eq!(m["byRoute"][1]["route"], "Exit B");
    assert_eq!(m["byRoute"][1]["requests"], 1);
}
#[tokio::test]
async fn previous_and_current_windows_keep_only_recoverable_pruned_traffic() {
    let db = db().await;
    let now = 80 * HOUR + HOUR / 2;
    let c = now - DAY;
    for t in [
        c - DAY,
        c - DAY + 1,
        c - HOUR,
        c - 1,
        c,
        c + 1,
        c + HOUR,
        now,
    ] {
        let failed = t == c + 1;
        row(
            &db,
            t,
            "p",
            "r",
            if failed { 500 } else { 200 },
            "",
            if failed { 80 } else { 10 },
        )
        .await;
    }
    roll(&db).await;
    sqlx::query("DELETE FROM requests WHERE time IN (?,?,?)")
        .bind(c - HOUR)
        .bind(c + HOUR)
        .bind(now)
        .execute(&db)
        .await
        .unwrap();
    let m = summary(&db, 24, now, &json!({})).await.unwrap();
    assert_eq!(m["requests"], 3);
    assert_eq!(m["previousRequests"], 4);
    assert_eq!(m["successRate"], 66.7);
    assert_eq!(m["errors"], 1);
    assert_eq!(m["inputTokens"], 3);
    assert_eq!(m["outputTokens"], 6);
    assert_eq!(m["avgMs"], 33);
    assert_eq!(m["hourly"].as_array().unwrap().len(), 3);
    for (i, t) in [c + 1, c + HOUR, now].iter().enumerate() {
        assert_eq!(
            m["hourly"][i],
            json!({"hour":t/HOUR*HOUR,"requests":1,"tokens":3,"errors":i64::from(i==0),"avgMs":if i==0{80}else{10}})
        );
    }
    sqlx::query("DELETE FROM requests WHERE time=?")
        .bind(c + 1)
        .execute(&db)
        .await
        .unwrap();
    let m = summary(&db, 24, now, &json!({})).await.unwrap();
    assert_eq!(m["requests"], 2);
    assert_eq!(m["previousRequests"], 4);
    assert_eq!(m["errors"], 0);
}
#[tokio::test]
async fn failure_summary_excludes_cancellations_and_counts_provider_links() {
    let db = db().await;
    let now = 80 * HOUR;
    let queue =
        r#"{"error":{"type":"queue_full","message":"Gateway queue is full. Retry shortly."}}"#;
    for (delta, p, r, code, msg) in [
        (1000, "a", "", 429, queue),
        (2000, "a", "", 429, queue),
        (3000, "b", "Relay", 502, "Slot 12 failed"),
        (4000, "b", "Relay", 502, "Slot 34 failed"),
        (5000, "a", "Direct connection", 499, "Client disconnected"),
        (6000, "a", "Direct connection", 200, ""),
        (7000, "b", "Relay", 200, ""),
        (DAY + 5000, "a", "Direct connection", 200, ""),
    ] {
        row(&db, now - delta, p, r, code, msg, 10).await;
    }
    roll(&db).await;
    let m = summary(&db, 24, now, &json!({})).await.unwrap();
    let failures = &m["failures"];
    assert_eq!(failures.as_array().unwrap().len(), 2, "{failures}");
    for msg in ["Gateway queue is full. Retry shortly.", "Slot 12 failed"] {
        assert!(
            failures
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["count"] == 2 && f["message"] == msg),
            "{failures}"
        );
    }
    assert_eq!(m["byProvider"][0]["requests"], 4);
    assert_eq!(m["byProvider"][0]["errors"], 3);
    let links = m["byLink"].as_array().unwrap();
    assert!(
        links
            .iter()
            .any(|l| l["provider"] == "b" && l["route"] == "Relay" && l["requests"] == 3)
    );
    assert!(links.iter().all(|l| l["route"] != ""));
    assert_eq!(m["previousRequests"], 1);
    assert_eq!(m["byKey"][0]["requests"], 7);
    assert_eq!(m["byKey"][0]["name"], "No key");
}
