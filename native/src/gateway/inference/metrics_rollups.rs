use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::path::Path;
const HOUR: u64 = 3_600_000;

pub(super) struct Hour {
    pub start: u64,
    pub n: u64,
    pub errors: u64,
    pub input: u64,
    pub output: u64,
    pub ms: u64,
}

pub(super) async fn missing(path: &Path, now: u64) -> sqlx::Result<Vec<Hour>> {
    let opts = SqliteConnectOptions::new().filename(path).read_only(true);
    let mut db = SqliteConnection::connect_with(&opts).await?;
    let first = (now.saturating_sub(super::WINDOW) / HOUR) as i64;
    let rows = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(
        "WITH detail AS (
        SELECT time/3600000 AS stamp, COUNT(*) n, SUM(status>=400) errors,
        SUM(input) input, SUM(output) output, SUM(ms) ms
        FROM requests WHERE time>=? GROUP BY stamp)
    SELECT h.hour,h.requests-COALESCE(d.n,0),h.errors-COALESCE(d.errors,0),
        h.input-COALESCE(d.input,0),h.output-COALESCE(d.output,0),h.ms-COALESCE(d.ms,0)
    FROM usage_hourly h LEFT JOIN detail d ON d.stamp=h.hour
    WHERE h.hour BETWEEN ? AND ? AND h.requests>COALESCE(d.n,0)",
    )
    .bind(first * HOUR as i64)
    .bind(first)
    .bind((now / HOUR) as i64)
    .fetch_all(&mut db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(hour, n, errors, input, output, ms)| Hour {
            start: hour as u64 * HOUR,
            n: n as u64,
            errors: errors.clamp(0, n) as u64,
            input: input.max(0) as u64,
            output: output.max(0) as u64,
            ms: ms.max(0) as u64,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::{MetricsStore, RequestRecord};
    use super::*;
    use serde_json::json;
    use sqlx::Executor;
    #[tokio::test]
    async fn dashboard_hydration_recovers_pruned_hours_without_double_counting() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("activity.sqlite");
        crate::storage::prepare(dir.path()).await.unwrap();
        let mut db = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(db_path))
            .await
            .unwrap();
        let now = 80 * HOUR + HOUR / 2;
        let cutoff = now - 24 * HOUR;
        for (i, t) in [
            cutoff - 24 * HOUR,
            cutoff - 24 * HOUR + 1,
            cutoff - HOUR,
            cutoff - 1,
            cutoff,
            cutoff + 1,
            cutoff + HOUR,
            now,
        ]
        .iter()
        .enumerate()
        {
            sqlx::query("INSERT INTO requests(id,time,provider,model,route,status,error,ms,input,output,keyId) VALUES(?, ?, 'p', 'm', 'r', ?, '', ?, 1, 2, '')")
            .bind(i.to_string()).bind(*t as i64).bind(if i==5{500}else{200}).bind(if i==5{80}else{10}).execute(&mut db).await.unwrap();
        }
        sqlx::query(include_str!("../../storage/schema/hourly.sql"))
            .bind(0i64)
            .execute(&mut db)
            .await
            .unwrap();
        db.execute("DELETE FROM requests WHERE id IN ('2','6','7')")
            .await
            .unwrap();
        let store = MetricsStore::with_persistence(dir.path());
        for _ in 0..2 {
            store.hydrate_at(now).await;
            let m = store.metrics_json(now, 0, json!({}), 0);
            assert_eq!(m["requests"], 3, "{m}");
            assert_eq!(m["previousRequests"], 4);
            assert_eq!(m["errors"], 1);
            assert_eq!(m["inputTokens"], 3);
            assert_eq!(m["outputTokens"], 6);
            assert_eq!(m["avgMs"], 33);
            assert_eq!(m["hourly"].as_array().unwrap().len(), 3);
        }
        db.execute("DELETE FROM requests WHERE id='5'")
            .await
            .unwrap();
        let next = MetricsStore::with_persistence(dir.path());
        next.hydrate_at(now).await;
        let m = next.metrics_json(now, 0, json!({}), 0);
        assert_eq!(m["requests"], 2);
        assert_eq!(m["errors"], 0);
        db.close().await.unwrap();
    }

    #[test]
    fn dashboard_counts_exit_and_key_traffic_and_excludes_future_detail() {
        let store = MetricsStore::default();
        let now = 80 * HOUR;
        let day = 24 * HOUR;
        let queue = r#"{"error":{"message":"Gateway queue is full. Retry shortly."}}"#;
        for (t, p, r, code, msg) in [
            (now - 1000, "a", "", 429, queue),
            (now - 2000, "a", "", 429, queue),
            (now - 3000, "b", "Relay", 502, "Slot 12 failed"),
            (now - 4000, "b", "Relay", 502, "Slot 34 failed"),
            (now - 5000, "a", "Direct", 499, "Client disconnected"),
            (now - 6000, "a", "Direct", 200, ""),
            (now - 7000, "b", "Relay", 200, ""),
            (now - day, "a", "Direct", 200, ""),
            (now + 1, "a", "Direct", 200, ""),
        ] {
            store.record(RequestRecord {
                time: t,
                provider: p.into(),
                route: r.into(),
                status: code,
                error: msg.into(),
                ..Default::default()
            });
        }
        let m = store.metrics_json(now, 0, json!({}), 0);
        assert_eq!(m["requests"], 7);
        assert_eq!(m["previousRequests"], 1);
        assert_eq!(m["byKey"][0]["name"], "No key");
        assert_eq!(m["byKey"][0]["requests"], 7);
        assert_eq!(m["byProvider"][0]["errors"], 3);
        assert_eq!(m["byRoute"][0]["route"], "Relay");
        assert_eq!(m["byRoute"][0]["requests"], 3);
        assert_eq!(m["byRoute"][0]["errors"], 2);
        let links = m["byLink"].as_array().unwrap();
        assert!(links.iter().all(|l| l["route"] != ""));
        assert!(
            links
                .iter()
                .any(|l| l["provider"] == "b" && l["route"] == "Relay" && l["requests"] == 3)
        );
        assert_eq!(m["failures"].as_array().unwrap().len(), 2);
        for msg in ["Gateway queue is full. Retry shortly.", "Slot 12 failed"] {
            assert!(
                m["failures"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["count"] == 2 && f["message"] == msg)
            );
        }
    }
}
