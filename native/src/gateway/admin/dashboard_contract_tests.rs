use super::*;
use crate::gateway::native_metrics::RequestRecord;

#[tokio::test]
async fn diagnostics_merge_bounded_request_details_and_list_short_grants() {
    let f = fixture().await;
    set(&f, json!({"models":["text"]}));
    let catalog: Value = f
        .client
        .get(format!("{}/v1/models", f.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = catalog["data"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["id"] == "oa/text"));
    assert!(!rows.iter().any(|r| r["id"] == "oa/tool"));
    let db = &f.state.backend.db;
    sqlx::query("CREATE TABLE requests(id TEXT,time INTEGER,model TEXT,protocol TEXT,route TEXT,status INTEGER,ms INTEGER,error TEXT,detail TEXT,fault INTEGER)").execute(db).await.unwrap();
    sqlx::query("INSERT INTO requests VALUES ('old',1,'m','chat','direct',200,1,NULL,'{}',0),('r2',2,'m','chat','direct',502,1,'bad','{}',1),('offline',0,'m','chat','direct',0,1,'failed','{}',1)").execute(db).await.unwrap();
    for (time, status) in [(2, 502), (3, 200), (4, 504), (5, 429), (6, 503)] {
        let detail = if time == 6 {
            json!({"route":{"platformStatus":503}})
        } else {
            json!({"ok":true})
        };
        f.state.metrics.record(RequestRecord {
            id: format!("r{time}"),
            time,
            status,
            key: "sensitive".into(),
            account_id: "private".into(),
            detail: Some(detail),
            ..Default::default()
        });
    }
    let get = |q: &str| {
        f.client
            .get(format!("{}/admin/diagnostics?{q}", f.base))
            .bearer_auth("synthetic")
            .send()
    };
    let data: Value = get("failures=-1&baseline=-1")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for (name, id) in [("failures", "r4"), ("baseline", "r3")] {
        assert_eq!(data[name].as_array().unwrap().len(), 1);
        assert_eq!(data[name][0]["id"], id);
    }
    let all: Value = get("").await.unwrap().json().await.unwrap();
    let ids = |name: &str| {
        all[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("failures"), ["r4", "r2", "offline"]);
    assert_eq!(ids("baseline"), ["r3", "old"]);
    assert!(!all.to_string().contains("sensitive") && !all.to_string().contains("private"));
}

#[tokio::test]
async fn signed_dashboard_sessions_revoke_and_lock_out_failed_logins() {
    let f = fixture().await;
    let client = reqwest::Client::new();
    let get = |path: &str, cookie: &str| {
        client
            .get(format!("{}/admin/{path}", f.base))
            .header("cookie", cookie)
            .send()
    };
    let login = |password: &str| {
        client
            .post(format!("{}/admin/login", f.base))
            .json(&json!({"password":password}))
            .send()
    };
    assert_eq!(
        get("whoami", "")
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["authenticated"],
        false
    );
    let ok = login("synthetic").await.unwrap();
    let header = ok.headers()["set-cookie"].to_str().unwrap();
    assert!(header.contains("HttpOnly"));
    let cookie = header.split(';').next().unwrap();
    assert!(cookie.starts_with("polygate_session="));
    assert_eq!(get("state", cookie).await.unwrap().status(), 200);
    assert_eq!(
        get("whoami", cookie)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["authenticated"],
        true
    );
    assert_eq!(
        get("state", &format!("{cookie}x")).await.unwrap().status(),
        401
    );
    let out = client
        .post(format!("{}/admin/signout-all", f.base))
        .header("cookie", cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), 200);
    assert_eq!(get("state", cookie).await.unwrap().status(), 401);
    for _ in 0..5 {
        assert_eq!(login("wrong").await.unwrap().status(), 401);
    }
    let locked = login("synthetic").await.unwrap();
    assert_eq!(locked.status(), 429);
    assert!(
        locked.headers()["retry-after"]
            .to_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > 0
    );
}

#[tokio::test]
async fn metrics_and_prometheus_require_dashboard_credentials() {
    let f = fixture().await;
    f.json(CHAT, chat("oa/text", json!({}))).await;
    let get = |path: &str| f.client.get(format!("{}{path}", f.base));
    for path in ["/metrics", "/admin/metrics", "/admin/diagnostics"] {
        assert_eq!(get(path).send().await.unwrap().status(), 401);
    }
    let data: Value = get("/admin/metrics")
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(data["requests"], 1);
    assert!(data["p95"].as_u64().unwrap() >= data["p50"].as_u64().unwrap());
    assert!(data["byModel"].is_array());
    assert!(!data["keys"].as_array().unwrap().is_empty());
    let text = get("/metrics")
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        text.contains("# TYPE polygate_requests_24h gauge") && text.contains("polygate_ready 1")
    );
}
