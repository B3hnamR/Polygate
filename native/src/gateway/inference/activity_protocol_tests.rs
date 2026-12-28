use super::*;

#[tokio::test]
async fn retries_and_crlf_complete_once_while_short_nonstream_replies_fail() {
    for (model, stream, expected) in [
        ("recover", false, 200),
        ("crlf", true, 200),
        ("cut", false, 502),
    ] {
        let f = fixture().await;
        crate::storage::update_settings(&f.state_dir, |s| {
            s["cooldowns"] = json!(true);
            s["retries"] = json!(1);
            s["providers"][0]["apiKey"] = json!("remote-secret-key");
            Ok::<_, ()>(())
        })
        .unwrap()
        .unwrap();
        let id = format!("oa/{model}");
        let chat = json!({"model":id,"stream":stream,"messages":[{"role":"user","content":"private-prompt-4417"}]});
        let (status, reply) = f.send("/v1/chat/completions", chat).await;
        assert_eq!(status, expected, "{model}: {reply}");
        if model == "cut" {
            assert!(reply.contains("ended before a terminal event"), "{reply}");
            assert!(!reply.contains("partial"));
        }
        if stream {
            assert!(reply.contains("[DONE]"), "{reply}");
        }
        let logs = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let rows = f.metrics.recent_logs(5);
                if !rows.is_empty() {
                    break rows;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(logs.len(), 1);
        let row = &logs[0];
        assert_eq!(row.status, expected);
        if expected == 200 {
            let model = f.models.get(&id).unwrap();
            assert_eq!(model.state, ModelState::Available);
            assert_eq!(model.fail_count, 0);
            assert_eq!(model.cooldown_until, 0.0);
            assert!(row.error.is_empty());
        }
        let attempts = row.detail.as_ref().unwrap()["attempts"].as_array().unwrap();
        if model == "recover" {
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[0]["response"]["status"], 503);
            assert_eq!(attempts[1]["response"]["status"], 200);
        }
        let text = serde_json::to_string(row).unwrap();
        for secret in [
            "private-prompt-4417",
            "remote-secret-key",
            SECRET,
            "upstream-secret",
        ] {
            assert!(
                !text.contains(secret),
                "private data escaped into request log"
            );
        }
    }
}

#[test]
fn redact_bearer_tokens_in_activity_errors() {
    let text = super::super::native_diagnostics::redact("Bad request: Bearer upstream-secret");
    assert_eq!(text, "Bad request: [redacted]");
}

async fn persisted(f: &Fixture) -> sqlx::SqlitePool {
    let path = f.state_dir.join("activity.sqlite");
    let row = f.metrics.recent_logs(1).pop().unwrap();
    super::super::native_metrics_db::persist_record(path.clone(), row).await;
    sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(path))
        .await
        .unwrap()
}

#[tokio::test]
async fn one_model_failure_after_retries_creates_one_fault_and_one_cooldown() {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["cooldowns"] = json!(true);
        s["retries"] = json!(2);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let chat = json!({"model":"oa/temporary","messages":[{"role":"user","content":"hi"}]});
    let response = f
        .client
        .post(format!("{}/v1/chat/completions", f.base))
        .json(&chat)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
    assert!(!response.headers().contains_key("retry-after"));
    assert_eq!(f.call_count(), 3);
    let pool = persisted(&f).await;
    let faults = sqlx::query_scalar::<_, i64>("SELECT fault FROM requests")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(faults, [1]);
    pool.close().await;
    let model = f.models.get("oa/temporary").unwrap();
    assert_eq!(model.state, ModelState::Cooldown);
    assert_eq!(model.fail_count, 1);
    let s = crate::storage::load_settings(&f.state_dir).unwrap();
    assert_eq!(
        s["routes"][0]["cooldownUntil"].as_u64().unwrap_or_default(),
        0
    );
}

#[tokio::test]
async fn failed_proxy_then_direct_bills_two_routes_but_only_one_request() {
    let f = fixture().await;
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", proxy.local_addr().unwrap());
    let ask =
        json!({"model":"oa/text","messages":[{"role":"user","content":"hi"}],"max_tokens":40});
    let mut normalized = ask.clone();
    normalized["stream"] = json!(true);
    normalized["stream_options"] = json!({"include_usage":true});
    let input = normalized.to_string().encode_utf16().count().div_ceil(4) as i64;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["keys"][0]["budget"] = json!(2 * input + 40);
        s["retries"] = json!(1);
        s["failover"] = json!(true);
        s["providers"][0]["routes"] = json!({"ids":["first","direct"]});
        s["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"first","kind":"proxy","enabled":true,"url":url}));
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let drop_first = async {
        let (peer, _) = proxy.accept().await.unwrap();
        peer.readable().await.unwrap();
        drop(peer);
    };
    let ((status, reply), _) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::join!(f.send("/v1/chat/completions", ask), drop_first)
    })
    .await
    .unwrap();
    assert_eq!(status, 200, "{reply}");
    assert_eq!(f.call_count(), 1);
    f.keys.save(&f.state_dir);
    let saved = crate::storage::load_settings(&f.state_dir).unwrap();
    assert_eq!(saved["keys"][0]["used"], input + 17);
    let pool = persisted(&f).await;
    let rows = sqlx::query_as::<_, (String, i64, i64, i64)>(
        "SELECT route,requests,input,output FROM usage_daily ORDER BY route",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![("direct".into(), 1, 11, 6), ("first".into(), 0, input, 0)]
    );
    let result = sqlx::query_as::<_, (i64, String)>("SELECT fault,error FROM requests")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(result, [(0, String::new())]);
    pool.close().await;
}

#[tokio::test]
async fn explicit_quota_stops_retries_until_the_dashboard_disables_cooldowns() {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["cooldowns"] = json!(true);
        s["retries"] = json!(2);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let chat = json!({"model":"oa/busy","messages":[{"role":"user","content":"hi"}]});
    let path = "/v1/chat/completions";
    assert_eq!(f.send(path, chat.clone()).await.0, 429);
    assert_eq!(f.call_count(), 1);
    assert_eq!(f.models.get("oa/busy").unwrap().state, ModelState::Cooldown);
    let response = f
        .client
        .post(format!("{}/admin/settings", f.base))
        .bearer_auth("synthetic")
        .json(&json!({"cooldowns":false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
    assert_eq!(
        crate::storage::load_settings(&f.state_dir).unwrap()["cooldowns"],
        false
    );
    for calls in 1..=3 {
        if calls > 1 {
            assert_eq!(f.send(path, chat.clone()).await.0, 429);
        }
        let model = f.models.get("oa/busy").unwrap();
        assert_ne!(model.state, ModelState::Cooldown);
        assert_eq!(model.cooldown_until, 0.0);
        assert_eq!(f.call_count(), calls);
    }
}

#[tokio::test]
async fn dashboard_reports_client_and_compatible_shapes_without_messages_or_keys() {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["cooldowns"] = json!(true);
        s["retries"] = json!(0);
        s["providers"][0]["apiKey"] = json!("remote-secret-key");
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    for (model, expected) in [("oa/text", 200), ("oa/temporary", 503)] {
        let mut chat = json!({"model":model,"stream":false,"messages":[
            {"role":"system","content":"<env>\n Platform: linux\n</env>"},
            {"role":"user","content":"PRIVATE-PROMPT-TEXT-4417"}
        ]});
        if expected == 200 {
            chat["tools"] = json!([{"type":"function","function":{"name":"private-tool","description":"private-description","parameters":{"type":"object"}}}]);
        }
        assert_eq!(f.send("/v1/chat/completions", chat).await.0, expected);
        let row = f
            .metrics
            .recent_logs(5)
            .into_iter()
            .find(|r| r.model == model)
            .unwrap();
        assert!(row.has_detail);
        let reply = f
            .client
            .get(format!("{}/admin/request?id={}", f.base, row.id))
            .bearer_auth("synthetic")
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        let response: Value = serde_json::from_str(&reply.text().await.unwrap()).unwrap();
        let d = &response["detail"];
        assert_eq!(d["v"], 1);
        assert_eq!(d["model"], model);
        assert_eq!(d["status"], expected);
        assert_eq!(d["route"]["kind"], "direct");
        assert_eq!(d["cooldownsEnabled"], true);
        let client = &d["client"];
        assert_eq!(client["body"]["messages"], 2);
        assert_eq!(client["body"]["roles"], json!({"system":1,"user":1}));
        assert_eq!(client["body"]["stream"], false);
        assert_eq!(client["body"]["env"]["blocks"], 1);
        assert_eq!(client["body"]["env"]["blocksWithWorkingDirectory"], 0);
        assert!(client["headers"]["auth"]
            .as_str()
            .unwrap()
            .starts_with("Bearer key"));
        let attempt = &d["attempts"][0];
        assert_eq!(attempt["response"]["status"], expected);
        assert_eq!(attempt["method"], "POST");
        assert_eq!(attempt["url"], "/v1/chat/completions");
        assert_eq!(attempt["headers"]["auth"], "Bearer key (17 chars)");
        assert_eq!(attempt["body"]["stream"], true);
        for b in [&client["body"], &attempt["body"]] {
            assert_eq!(b["tools"], usize::from(expected == 200));
        }
        let text = d.to_string();
        for secret in [
            "PRIVATE-PROMPT-TEXT-4417",
            "remote-secret-key",
            SECRET,
            "private-tool",
            "private-description",
            "Platform: linux",
        ] {
            assert!(!text.contains(secret));
        }
    }
}
