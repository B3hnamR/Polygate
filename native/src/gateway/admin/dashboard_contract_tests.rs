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
    for time in 10..120 {
        f.state.metrics.record(RequestRecord {
            id: format!("a/{time}"),
            detail: Some(json!({"ok":false})),
            time,
            status: 502,
            ..Default::default()
        });
    }
    let capped: Value = get("failures=999&baseline=-1").await.unwrap().json().await.unwrap();
    assert_eq!(capped["failures"].as_array().unwrap().len(), 100);
    assert_eq!(capped["baseline"].as_array().unwrap().len(), 1);
    let read = |id: &str| {
        f.client.get(format!("{}/admin/request?other=1&id={id}", f.base))
            .header("x-pg-analytics", "requests")
            .bearer_auth("synthetic")
            .send()
    };
    let detail: Value = read("a%2F119").await.unwrap().json().await.unwrap();
    assert_eq!(detail["id"], "a/119");
    assert_eq!(read("a%252F119").await.unwrap().status(), 404);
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

#[tokio::test]
async fn scoped_keys_from_admin_crud_enforce_limits_and_rotation() {
    let f = fixture().await;
    let edit = |suffix: &str, body: Value| {
        f.client
            .post(format!("{}/admin/keys{suffix}", f.base))
            .bearer_auth("synthetic")
            .json(&body)
            .send()
    };
    let ask = chat("oa/text", json!({"max_tokens":40}));
    let invoke = |key: &Value, body: &Value| {
        f.client
            .post(format!("{}{CHAT}", f.base))
            .bearer_auth(key["value"].as_str().unwrap())
            .json(body)
            .send()
    };
    assert_eq!(
        edit("", json!({"name":"past","expiresAt":"2001-01-01"}))
            .await
            .unwrap()
            .status(),
        400
    );
    for (name, fields) in [
        ("rpm", json!({"rpm":2})),
        ("budget", json!({"budget":normalized_input_tokens(&ask)+40})),
        ("scope", json!({"models":["oa/text"]})),
        ("expiry", json!({})),
    ] {
        let mut create = fields;
        create["name"] = json!(name);
        let key = edit("", create)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["key"]
            .take();
        let id = &key["id"];
        match name {
            "rpm" => {
                for _ in 0..2 {
                    assert_eq!(invoke(&key, &ask).await.unwrap().status(), 200);
                }
                let denied = invoke(&key, &ask).await.unwrap();
                assert_eq!(denied.status(), 429);
                assert!(
                    denied.headers()["retry-after"]
                        .to_str()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap()
                        > 0
                );
                let changed = edit(
                    "/update",
                    json!({"id":id,"rpm":100,"resetUsage":true,"regenerate":true}),
                )
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()["key"]
                    .take();
                assert_ne!(key["value"], changed["value"]);
                assert_eq!(changed["requests"], 0);
                assert_eq!(invoke(&key, &ask).await.unwrap().status(), 401);
                assert_eq!(invoke(&changed, &ask).await.unwrap().status(), 200);
            }
            "budget" => {
                assert_eq!(invoke(&key, &ask).await.unwrap().status(), 200);
                let denied = invoke(&key, &ask).await.unwrap();
                assert_eq!(denied.status(), 429);
                assert_eq!(
                    denied.json::<Value>().await.unwrap()["error"]["type"],
                    "insufficient_quota"
                );
                f.keys.save(&f.state_dir);
                let settings = crate::storage::load_settings(&f.state_dir).unwrap();
                assert_eq!(
                    settings["keys"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|k| k["id"] == *id)
                        .unwrap()["used"],
                    17
                );
            }
            "scope" => {
                assert_eq!(
                    invoke(&key, &chat("oa/tool", json!({})))
                        .await
                        .unwrap()
                        .status(),
                    403
                );
                assert_eq!(invoke(&key, &ask).await.unwrap().status(), 200);
                let catalog: Value = f
                    .client
                    .get(format!("{}/v1/models", f.base))
                    .bearer_auth(key["value"].as_str().unwrap())
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                let ids: Vec<_> = catalog["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|m| m["id"].as_str())
                    .filter(|id| !id.starts_with("auto"))
                    .collect();
                assert_eq!(ids, ["oa/text"]);
                assert_eq!(
                    edit("/update", json!({"id":id,"enabled":false}))
                        .await
                        .unwrap()
                        .status(),
                    200
                );
                assert_eq!(invoke(&key, &ask).await.unwrap().status(), 403);
            }
            _ => {
                crate::storage::update_settings(&f.state_dir, |s| {
                    let row = s["keys"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|k| k["id"] == *id)
                        .unwrap();
                    row["expiresAt"] = json!(1);
                    Ok::<_, ()>(())
                })
                .unwrap()
                .unwrap();
                let denied = invoke(&key, &ask).await.unwrap();
                assert_eq!(denied.status(), 403);
                assert_eq!(
                    denied.json::<Value>().await.unwrap()["error"]["type"],
                    "key_expired"
                );
            }
        }
        assert_eq!(
            edit("/delete", json!({"id":id})).await.unwrap().status(),
            200
        );
    }
}

#[test]
fn dashboard_cookie_matches_legacy_vectors_at_expiry_and_revocation() {
    use crate::gateway::dashboard_auth::{check_session, issue_session};
    // Independent Node createHmac fixtures from the retired session contract.
    let key = [7; 32];
    let expiry = 1_900_000_000_000;
    for (epoch, tag) in [
        (
            0,
            "268091b5beb5c9d88248fa1623f2038461dd5de5599e58f5bd2d75d6720b2118",
        ),
        (
            1,
            "b1eea82d2615e1985587184196d43ef31b66b25d5959dd585fe18ba72ae62e9a",
        ),
        (
            123456,
            "f07210d1f76ccf76dc356d13f9874ce10bf49fbd29a0ca9615e5f4a5e38c69b4",
        ),
    ] {
        let value = format!("{expiry}.{epoch}.{tag}");
        assert_eq!(issue_session(&key, expiry, epoch), value);
        assert!(check_session(&key, &value, expiry - 1, epoch));
        assert!(!check_session(&key, &value, expiry, epoch));
        assert!(!check_session(&key, &value, expiry - 1, epoch + 1));
        assert!(!check_session(&[8; 32], &value, expiry - 1, epoch));
        assert!(!check_session(
            &key,
            &format!("{value}.extra"),
            expiry - 1,
            epoch
        ));
        assert!(!check_session(
            &key,
            &format!("0{value}"),
            expiry - 1,
            epoch
        ));
    }
}

#[test]
fn dashboard_login_and_key_windows_expire_independently() {
    use crate::gateway::dashboard_auth::LoginGate;
    let mut login = LoginGate::default();
    let mut keys = LoginGate::new(30, 300_000, 5000);
    let now = 1_900_000_000_000;
    let ip = "192.0.2.7";
    for _ in 0..5 {
        assert_eq!(login.retry_after_secs(ip, now), 0);
        login.fail(ip, now);
    }
    assert_eq!(login.retry_after_secs("::ffff:192.0.2.7", now), 600);
    assert_eq!(keys.retry_after_secs(ip, now), 0);
    for _ in 0..30 {
        keys.fail("2001:db8:0:1::1", now);
    }
    assert_eq!(keys.retry_after_secs("2001:db8:0:1::2", now), 300);
    assert_eq!(keys.retry_after_secs("2001:db8:0:2::1", now), 0);
    login.clear(ip);
    assert_eq!(login.retry_after_secs(ip, now), 0);
    assert_eq!(keys.retry_after_secs("2001:db8:0:1::1", now + 299_999), 1);
    assert_eq!(keys.retry_after_secs("2001:db8:0:1::1", now + 300_000), 0);
}

#[tokio::test]
async fn dashboard_and_planner_agree_on_direct_backup_permission() {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["routeId"] = json!("p");
        s["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"p","kind":"proxy","enabled":true,"url":"http://127.0.0.1:9"}));
        s.as_object_mut().unwrap().remove("allowDirect");
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    for (enabled, allowed) in [(true, false), (false, true), (true, true)] {
        if allowed {
            crate::storage::update_settings(&f.state_dir, |s| {
                s["allowDirect"] = json!(true);
                Ok::<_, ()>(())
            })
            .unwrap()
            .unwrap();
            let response = f
                .client
                .post(format!("{}/admin/routes/toggle", f.base))
                .bearer_auth("synthetic")
                .json(&json!({"id":"direct","enabled":enabled}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
        }
        let state = f
            .client
            .get(format!("{}/admin/state", f.base))
            .bearer_auth("synthetic")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let s = crate::storage::load_settings(&f.state_dir).unwrap();
        let plan = |p: &Value| {
            crate::gateway::native_route_plan::plan(
                &s,
                p,
                "openai",
                0,
                &std::sync::atomic::AtomicUsize::new(0),
                "oa/text",
                true,
            )
        };
        let ids = plan(&Value::Null).unwrap();
        assert_eq!(ids[0], "p");
        assert_eq!(ids.contains(&"direct".to_owned()), enabled && allowed);
        assert_eq!(plan(&json!({"routeId":"direct"})).is_ok(), enabled);
        let backup = state["backup"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "direct")
            .unwrap();
        assert_eq!(state["settings"]["allowDirect"], allowed);
        assert_eq!(backup["usable"], enabled && allowed);
        assert_eq!(
            state["routeInfo"]["direct"]["role"],
            if enabled && allowed { "backup" } else { "off" }
        );
        if !enabled {
            assert_eq!(backup["why"], "switched off");
        }
    }
}

#[tokio::test]
async fn rejected_settings_are_atomic_and_accepted_limits_resize_admission() {
    let f = fixture().await;
    let saved = || crate::storage::load_settings(&f.state.backend.state_dir).unwrap();
    let post = |v: Value| {
        f.client
            .post(format!("{}/admin/settings", f.base))
            .bearer_auth("synthetic")
            .json(&v)
            .send()
    };
    let initial = saved();
    for patch in [
        json!({"maxConcurrent":5,"retries":9}),
        json!({"timeoutMs":null}),
    ] {
        assert_eq!(post(patch).await.unwrap().status(), 400);
        assert_eq!(initial, saved());
    }
    assert_eq!(
        post(json!({"maxConcurrent":6,"maxQueue":0}))
            .await
            .unwrap()
            .status(),
        200
    );
    let config = saved();
    let mut tickets = vec![];
    for i in 0..7 {
        let key = crate::gateway::native_keys::ClientKey::read(
            &json!({"id":i.to_string(),"enabled":true}),
        );
        let slot = f
            .state
            .keys
            .admit(&key, &config, std::time::Duration::from_secs(1))
            .await;
        if i == 6 {
            assert!(slot.is_err())
        } else {
            tickets.push(slot.unwrap());
        }
    }
    assert_eq!(f.state.keys.counts(), (6, 0));
}

#[tokio::test]
async fn dashboard_default_key_changes_only_on_explicit_selection() {
    let f = fixture().await;
    let edit = |suffix: &str, body: Value| {
        f.client
            .post(format!("{}/admin/keys{suffix}", f.base))
            .bearer_auth("synthetic")
            .json(&body)
            .send()
    };
    let default = || crate::storage::load_settings(&f.state_dir).unwrap()["defaultKeyId"].clone();
    let first = edit(
        "",
        json!({"name":"Editor","models":["oa/text"],"rpm":30,"default":true}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    let key = &first["key"];
    assert_eq!(key["models"], json!(["oa/text"]));
    assert_eq!(key["rpm"], 30);
    assert!(key["id"].is_string());
    assert_eq!(default(), key["id"]);
    let second = edit("", json!({"name":"Terminal"}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(default(), key["id"]);
    let id = &second["key"]["id"];
    assert!(id.is_string());
    assert_ne!(*id, key["id"]);
    assert_eq!(
        edit("/update", json!({"id":id,"default":true}))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(default(), *id);
}

#[tokio::test]
async fn dashboard_account_metrics_match_windows_and_persisted_usage_labels() {
    let f = fixture().await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    settings["zai"] = json!({"accounts":[{"id":"acc-m1","email":"pool1@example.invalid"}]});
    crate::storage::save_settings(&f.state_dir, settings).unwrap();
    for (minutes, input, output) in [(240,200,100), (10,100,50), (1,10,20)] {
        f.state.metrics.record(RequestRecord {
            id: format!("r{minutes}"),
            time: now - minutes * 60_000,
            account_id: "acc-m1".into(),
            model: "zai/GLM-5.4".into(),
            provider: "zai".into(),
            protocol: "chat".into(),
            route: "Direct".into(),
            key: "k".into(),
            status: 200,
            input_tokens: input,
            output_tokens: output,
            ..Default::default()
        });
    }
    let get = |path: &str| {
        f.client.get(format!("{}/admin/{path}", f.base))
            .bearer_auth("synthetic").send()
    };
    for (hours, count, tokens) in [(1,2,180), (6,3,480), (24,3,480)] {
        let data: Value = get(&format!("metrics?range={hours}h")).await.unwrap().json().await.unwrap();
        assert_eq!(data["rangeHours"], hours);
        assert_eq!(data["requests"], count);
        assert_eq!(data["byAccount"][0]["name"], "pool1@example.invalid");
        assert_eq!(data["byAccount"][0]["tokens"], tokens);
        for group in ["byAccount", "byModel", "byRoute", "byKey"] {
            assert_eq!(data[group][0]["requests"], count, "{group} {}", data[group]);
        }
    }
    let db = &f.state.backend.db;
    sqlx::raw_sql("CREATE TABLE usage_daily(day INTEGER,model TEXT,route TEXT,requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
        CREATE TABLE usage_keys_daily(day INTEGER,key TEXT,requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);
        CREATE TABLE usage_accounts_daily(day INTEGER,account TEXT,requests INTEGER,errors INTEGER,input INTEGER,output INTEGER,ms INTEGER);")
        .execute(db).await.unwrap();
    sqlx::query("INSERT INTO usage_accounts_daily VALUES(?, 'acc-m1',2,0,300,150,800)")
        .bind((now / 86_400_000) as i64).execute(db).await.unwrap();
    let data: Value = get("usage?days=7").await.unwrap().json().await.unwrap();
    assert_eq!(data["accounts"][0]["name"], "pool1@example.invalid");
    assert_eq!(data["accounts"][0]["tokens"], 450);
}
