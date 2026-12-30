use super::*;
use crate::gateway::{
    native_metrics::MetricsStore, native_route_plan::mark_free_limit, relay_history,
};
use serde_json::json;
const DAY: u64 = 86_400_000;

#[tokio::test]
async fn relay_rollups_survive_pruning_and_count_each_exit_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = connect(&dir.path().join("activity.sqlite")).await.unwrap();
    let settings = json!({"routes":[
        {"id":"a","kind":"relay","name":"Vercel relay fra1 (good)"},
        {"id":"b","kind":"relay","name":"Vercel relay iad1 (bad)"}
    ]});
    for i in 0..7 {
        let mut attempts =
            vec![json!({"relay":true,"route":"a","response":{"status":if i==6{403}else{200}}})];
        if i < 6 {
            attempts.insert(0,json!({"relay":true,"route":"b","platformStatus":if i<4{403}else{302},"response":{"status":503}}));
        }
        let rec = RequestRecord {
            id: format!("r{i}"),
            time: 100 * DAY,
            route: "a".into(),
            status: if i == 6 { 403 } else { 200 },
            detail: Some(json!({"attempts":attempts})),
            ..Default::default()
        };
        store(&db, rec.clone()).await.unwrap();
        assert!(store(&db, rec).await.is_err());
    }
    for i in 0..3 {
        let rec = RequestRecord {
            id: format!("older{i}"),
            time: 98 * DAY,
            route: "b".into(),
            status: 503,
            detail: Some(
                json!({"route":{"platformStatus":503},"attempts":[{"relay":true,"route":"b","platformStatus":503,"response":{"status":503}}]}),
            ),
            ..Default::default()
        };
        store(&db, rec).await.unwrap();
    }
    let faults: i64 = sqlx::query_scalar("SELECT SUM(fault) FROM requests")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(faults, 0);
    sqlx::query("DELETE FROM requests")
        .execute(&db)
        .await
        .unwrap();
    let metrics = MetricsStore::default();
    for days in [7, 30] {
        let now = 105 * DAY;
        let history = relay_history::daily(&db, now, days).await.unwrap();
        let report = metrics.relay_report_from_history(days, now, Some(&settings), &history);
        assert_eq!(report["days"], days);
        let a = &report["relays"][0];
        let b = &report["relays"][1];
        assert_eq!(
            json!([a["ok"], a["refused"], a["region"], a["tone"]]),
            json!([6, 1, "fra1", "good"])
        );
        assert_eq!(
            json!([b["ok"], b["refused"], b["redirected"], b["region"]]),
            json!([0, 4, 2, "iad1"])
        );
        if days == 30 {
            assert_eq!(
                json!([b["activeDays"], b["failed"], b["tone"]]),
                json!([2, 3, "bad"])
            );
            assert!(b["advice"].as_str().unwrap().contains("never worked"));
        } else {
            assert_eq!(
                json!([b["activeDays"], b["failed"], b["tone"]]),
                json!([1, 0, "warn"])
            );
        }
    }
    db.close().await;
}

#[tokio::test]
async fn relay_limit_counts_one_spell_and_does_not_claim_success() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [48u8; 32]).unwrap();
    let settings = json!({"providers":[],"routes":[{"id":"r","kind":"relay","url":"https://r.invalid","enabled":true}]});
    crate::storage::save_settings(root, settings.clone()).unwrap();
    let db = connect(&root.join("activity.sqlite")).await.unwrap();
    for (i, now) in [1000, 2000, 3000, 4_000_000].into_iter().enumerate() {
        let first = mark_free_limit(root, &settings, "r", now, 3600);
        let rec = RequestRecord {
            id: format!("lim{i}"),
            time: now,
            route: "r".into(),
            status: 429,
            detail: Some(
                json!({"attempts":[{"relay":true,"route":"r","newLimit":first,"response":{"status":429}}]}),
            ),
            ..Default::default()
        };
        store(&db, rec).await.unwrap();
        let history = relay_history::daily(&db, now, 7).await.unwrap();
        let report =
            MetricsStore::default().relay_report_from_history(7, now, Some(&settings), &history);
        let relay = &report["relays"][0];
        assert_eq!(relay["usedUp"], if i == 3 { 2 } else { 1 });
        assert_eq!(relay["tone"], "neutral");
        assert!(relay["advice"].as_str().unwrap().contains("limit/access"));
        assert!(!relay["advice"].as_str().unwrap().contains("00:00"));
    }
    db.close().await;
}

#[test]
fn persisted_days_keep_newer_relay_samples_and_ignore_cancellations() {
    let store = MetricsStore::default();
    let settings = json!({"routes":[{"id":"a","kind":"relay"}]});
    for (day, status) in [(99, 500), (100, 302), (100, 499), (100, 200)] {
        store.record(RequestRecord {
            time: day * DAY,
            route: "a".into(),
            status,
            ..Default::default()
        });
    }
    let history = [(99, "a".into(), "ok".into(), 2)];
    let report = store.relay_report_from_history(7, 100 * DAY, Some(&settings), &history);
    let row = &report["relays"][0];
    assert_eq!(row["requests"], 4);
    assert_eq!(row["redirected"], 1);
    assert_eq!(row["errors"], 1);
    assert_eq!(row["failed"], 0);
    assert_eq!(row["daily"][1]["errors"], 1);
}
