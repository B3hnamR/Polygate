use super::*;
use serde_json::json;

fn retry() -> RequestRecord {
    RequestRecord {
        id: "multi".into(),
        time: 1_700_000_000_000,
        model: "oa/b".into(),
        route: "second".into(),
        provider: "oa".into(),
        protocol: "chat".into(),
        status: 200,
        ms: 78,
        key: "fixture".into(),
        account_id: "acct".into(),
        input_tokens: 39,
        output_tokens: 3,
        has_detail: true,
        detail: Some(json!({"attempts":[
            {"route":"first","model":"oa/a","input":37,"output":0,"response":{"status":502}},
            {"route":"second","model":"oa/b","input":2,"output":3,"response":{"status":200}}
        ]})),
        ..Default::default()
    }
}

#[tokio::test]
async fn gateway_rollups_commit_once_and_split_attempt_costs_by_model_and_route() {
    let dir = tempfile::tempdir().unwrap();
    let pool = connect(&dir.path().join("activity.sqlite")).await.unwrap();
    sqlx::query("CREATE TRIGGER reject_last BEFORE INSERT ON usage_accounts_daily BEGIN SELECT RAISE(ABORT,'test'); END").execute(&pool).await.unwrap();
    assert!(store(&pool, retry()).await.is_err());
    for name in [
        "requests",
        "usage_daily",
        "usage_keys_daily",
        "usage_accounts_daily",
        "usage_hourly",
    ] {
        let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {name}"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "{name}");
    }
    sqlx::query("DROP TRIGGER reject_last")
        .execute(&pool)
        .await
        .unwrap();
    store(&pool, retry()).await.unwrap();
    assert!(store(&pool, retry()).await.is_err());
    let rows = sqlx::query_as::<_, (String, String, i64, i64, i64, i64, i64)>(
        "SELECT model,route,requests,errors,input,output,ms FROM usage_daily ORDER BY route",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("oa/a".into(), "first".into(), 0, 0, 37, 0, 0),
            ("oa/b".into(), "second".into(), 1, 0, 2, 3, 78)
        ]
    );
    for name in ["usage_keys_daily", "usage_accounts_daily", "usage_hourly"] {
        let totals = sqlx::query_as::<_, (i64, i64, i64, i64)>(&format!(
            "SELECT requests,input,output,errors FROM {name}"
        ))
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(totals, [(1, 39, 3, 0)]);
    }
    let fault: i64 = sqlx::query_scalar("SELECT fault FROM requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(fault, 0);
    pool.close().await;
}

#[tokio::test]
async fn incomplete_breakdown_uses_the_request_totals_once() {
    let dir = tempfile::tempdir().unwrap();
    let pool = connect(&dir.path().join("activity.sqlite")).await.unwrap();
    let mut row = retry();
    row.detail.as_mut().unwrap()["attempts"][0]["input"] = json!(12);
    row.key.clear();
    store(&pool, row).await.unwrap();
    let rows = sqlx::query_as::<_, (String, i64, i64, i64)>(
        "SELECT route,requests,input,output FROM usage_daily",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![("second".into(), 1, 39, 3)]);
    // Match the legacy writer and keys.sql backfill for requests without a key.
    let keys = sqlx::query_as::<_, (String, i64, i64, i64)>(
        "SELECT key,requests,input,output FROM usage_keys_daily",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(keys, vec![(String::new(), 1, 39, 3)]);
    pool.close().await;
}

#[tokio::test]
async fn persisted_usage_keeps_zero_days_labels_and_totals_after_log_pruning() {
    const DAY: u64 = 86_400_000;
    const NOW: u64 = 20_000 * DAY;
    let dir = tempfile::tempdir().unwrap();
    let pool = connect(&dir.path().join("activity.sqlite")).await.unwrap();
    for (id, age, model, route, status, input, output, ms, key) in [
        ("ok", 0, "a/one", "Direct", 200, 10, 20, 100, "k-client"),
        ("fail", 0, "a/one", "Direct", 500, 10, 20, 100, "k-client"),
        (
            "other",
            2,
            "a/two",
            "Relay",
            200,
            5,
            5,
            300,
            "k-gone-123456",
        ),
        ("old", 40, "a/one", "Direct", 200, 10, 20, 100, ""),
    ] {
        let record = RequestRecord {
            id: id.into(),
            time: NOW - age * DAY,
            model: model.into(),
            route: route.into(),
            provider: "p".into(),
            protocol: "chat".into(),
            status,
            input_tokens: input,
            output_tokens: output,
            ms,
            key: key.into(),
            ..Default::default()
        };
        store(&pool, record).await.unwrap();
    }
    let fallback = super::super::native_metrics::MetricsStore::default();
    fallback.record(RequestRecord {
        time: NOW,
        status: 200,
        ..Default::default()
    });
    assert_eq!(
        fallback.usage_json_with_settings(7, NOW, None)["keys"][0]["name"],
        "No key"
    );
    let labels = json!({"key":{"k-client":"Coding client"}});
    let query = |days| crate::analytics::usage(&pool, days, NOW as i64, &labels);
    let week = query(7).await.unwrap();
    assert_eq!(week["days"], 7);
    assert_eq!(week["daily"].as_array().unwrap().len(), 7);
    for (field, expected) in [
        ("requests", 3),
        ("errors", 1),
        ("input", 25),
        ("output", 45),
        ("activeDays", 2),
    ] {
        assert_eq!(week["totals"][field], expected, "{field}");
    }
    for (i, n) in [(6, 2), (4, 1), (5, 0)] {
        assert_eq!(week["daily"][i]["requests"], n);
    }
    let one = &week["models"][0];
    assert_eq!(one["name"], "a/one");
    assert_eq!(one["avgMs"], 100);
    assert_eq!(one["daily"][6], 2);
    for item in [one, &week["keys"][0]] {
        assert_eq!(item["requests"], 2);
        assert_eq!(item["errors"], 1);
        assert_eq!(item["tokens"], 60);
    }
    assert_eq!(week["routes"][0]["name"], "Direct");
    assert_eq!(week["routes"][1]["name"], "Relay");
    assert_eq!(week["keys"][0]["name"], "Coding client");
    assert_eq!(week["keys"][1]["name"], "Deleted key k-gone");
    assert_eq!(query(5).await.unwrap()["days"], 30);
    assert_eq!(query(30).await.unwrap()["totals"]["requests"], 3);
    let quarter = query(90).await.unwrap();
    assert_eq!(quarter["totals"]["requests"], 4);
    assert!(
        quarter["keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["name"] == "No key")
    );
    sqlx::query("DELETE FROM requests")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(query(7).await.unwrap(), week);
    assert_eq!(query(90).await.unwrap(), quarter);
    pool.close().await;
}
