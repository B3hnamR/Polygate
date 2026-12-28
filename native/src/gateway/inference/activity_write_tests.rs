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
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM usage_keys_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    pool.close().await;
}
