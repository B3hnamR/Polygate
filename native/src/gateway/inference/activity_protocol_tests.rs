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
    assert_eq!(s["routes"][0]["status"], "healthy");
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
    assert_eq!(saved["routes"][1]["failures"], 1);
    assert_eq!(saved["routes"][0]["status"], "healthy");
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
        assert!(
            client["headers"]["auth"]
                .as_str()
                .unwrap()
                .starts_with("Bearer key")
        );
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

#[tokio::test]
async fn cancelled_delivery_and_background_catalog_never_open_the_circuit() {
    let (notify, started) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let f = fixture_with_pause(Some((notify, wait))).await;
    let before = crate::storage::load_settings(&f.state_dir).unwrap()["routes"].clone();
    let call = async {
        use super::super::{native_inference as inf, native_keys::ClientKey};
        let settings = crate::storage::load_settings(&f.state_dir).unwrap();
        inf::handle(
            &f.state,
            inf::Protocol::route("/v1/chat/completions").unwrap(),
            ClientKey::read(&settings["keys"][0]),
            &HeaderMap::new(),
            axum::body::Body::from(
                json!({"model":"oa/text","messages":[{"role":"user","content":"hi"}]}).to_string(),
            ),
        )
        .await
    };
    tokio::select! {
        result=call=>panic!("returned early: {}",result.status()),
        ready=tokio::time::timeout(std::time::Duration::from_secs(5),started)=>ready.unwrap().unwrap(),
    }
    let _ = release.send(());
    let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", local.local_addr().unwrap());
    let close = async {
        drop(local.accept().await.unwrap());
    };
    let fetch = super::super::native_catalog_sync::sync_openai_compat_models_via_exit(
        &f.state.backend.client,
        &super::super::compatible_exit::Exit::Direct {},
        &f.models,
        "oa",
        &base,
        None,
        None,
        None,
    );
    let (result, _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(fetch, close)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert_eq!(
        crate::storage::load_settings(&f.state_dir).unwrap()["routes"],
        before
    );
}

#[tokio::test]
async fn repeated_transport_failures_rest_the_proxy_and_recover_on_direct() {
    let f = fixture().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    crate::storage::update_settings(&f.state_dir, |s| {
        s["failover"] = json!(true);
        s["retries"] = json!(0);
        s["providers"][0]["routes"] = json!({"ids":["first","direct"]});
        s["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"first","kind":"proxy","enabled":true,"url":url}));
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let close = async {
        for _ in 0..3 {
            drop(listener.accept().await.unwrap());
        }
    };
    let chat = async {
        for i in 1..=4 {
            let (status, reply) = f
                .send(
                    "/v1/chat/completions",
                    json!({"model":"oa/text","messages":[{"role":"user","content":"hi"}]}),
                )
                .await;
            assert_eq!(status, 200, "{reply}");
            let saved = crate::storage::load_settings(&f.state_dir).unwrap();
            let proxy = &saved["routes"][1];
            if i < 3 {
                assert_eq!(proxy["failures"], i);
            } else {
                assert_eq!(proxy["opened"], 1);
                assert!(
                    proxy["cooldownUntil"].as_u64().unwrap()
                        > super::super::native_keys::now_ms() + 20_000
                );
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(9), async {
        tokio::join!(chat, close)
    })
    .await
    .unwrap();
    assert_eq!(f.call_count(), 4);
}

#[tokio::test]
async fn stalled_upstream_ends_each_client_protocol_and_records_timeout() {
    for path in ["/v1/chat/completions", "/v1/messages", "/v1/responses"] {
        let f = fixture().await;
        crate::storage::update_settings(&f.state_dir, |s| {
            s["timeoutMs"] = json!(1000);
            Ok::<_, ()>(())
        }).unwrap().unwrap();
        let body = if path == "/v1/responses" {
            json!({"model":"oa/pending","stream":true,"input":"hi"})
        } else {
            json!({"model":"oa/pending","stream":true,"max_tokens":50,"messages":[{"role":"user","content":"hi"}]})
        };
        let (status, text) = tokio::time::timeout(std::time::Duration::from_secs(8), f.send(path, body)).await.unwrap();
        assert_eq!(status, 200);
        assert!(text.contains("partial") && text.contains("Upstream stopped responding"), "{text}");
        if path == "/v1/chat/completions" {
            assert!(text.contains("\"error\"") && text.trim_end().ends_with("data: [DONE]"));
        } else {
            assert!(text.contains("event: error"), "{text}");
            assert!(!text.contains("response.completed") && !text.contains("message_stop"));
        }
        let rows = f.metrics.recent_logs(5);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, 504);
        assert_eq!(f.keys.counts(), (0, 0));
    }
}

#[tokio::test]
async fn global_proxy_failure_only_reaches_direct_when_permitted() {
    for allow in [false, true] {
        let f = fixture().await;
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", proxy.local_addr().unwrap());
        crate::storage::update_settings(&f.state_dir, |s| {
            s["routeId"] = json!("broken");
            s["rotate"] = json!(false);
            s["allowDirect"] = json!(allow);
            s["retries"] = json!(0);
            s["routes"].as_array_mut().unwrap().push(json!({
                "id":"broken","name":"Broken proxy","kind":"proxy","enabled":true,"url":url
            }));
            Ok::<_, ()>(())
        }).unwrap().unwrap();
        let request = f.client.post(format!("{}/v1/chat/completions", f.base))
            .json(&json!({"model":"oa/text","messages":[{"role":"user","content":"hi"}]})).send();
        let close = async {
            let (peer, _) = proxy.accept().await.unwrap();
            peer.readable().await.unwrap();
            drop(peer);
        };
        let (response, _) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            tokio::join!(request, close)
        }).await.unwrap();
        let response = response.unwrap();
        assert_eq!(response.status(), if allow { 200 } else { 502 }, "{allow}");
        if allow {
            assert_eq!(response.headers()["x-polygate-route"], "Direct%20connection");
        }
        let _ = response.bytes().await.unwrap();
        assert_eq!(f.call_count(), usize::from(allow));
    }
}

#[tokio::test]
async fn dashboard_records_one_redacted_attempt_for_a_limited_generation() {
    let f = fixture().await;
    let chat = json!({"model":"oa/text","stream":false,
        "messages":[{"role":"user","content":"kilo-busy"}],
        "tools":[{"type":"function","function":{"name":"private_one","parameters":{"type":"object"}}},
                 {"type":"function","function":{"name":"private_two","parameters":{"type":"object"}}}]});
    assert_eq!(f.send("/v1/chat/completions",chat).await.0,429);
    let rows = f.metrics.recent_logs(10);
    assert_eq!(rows.len(),1);
    let reply: Value = f.client.get(format!("{}/admin/request?id={}",f.base,rows[0].id))
        .bearer_auth("synthetic").send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let attempts = reply["detail"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(),1);
    let attempt = &attempts[0];
    assert_eq!(attempt["response"]["status"],429);
    assert_eq!(attempt["method"],"POST");
    assert_eq!(attempt["url"],"/v1/chat/completions");
    assert_eq!(attempt["body"]["tools"],2);
    for marker in ["kilo-busy","private_one","private_two",SECRET] {
        assert!(!attempt.to_string().contains(marker));
    }
}

#[tokio::test]
async fn retried_transport_failure_charges_one_model_cooldown() {
    let f = fixture().await;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let close = tokio::spawn(async move {
        for _ in 0..3 {
            let (stream, _) = socket.accept().await.unwrap();
            drop(stream);
        }
    });
    crate::storage::update_settings(&f.state_dir, |s| {
        s["cooldowns"] = json!(true);
        s["retries"] = json!(2);
        let provider = s["providers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["id"] == "oa")
            .unwrap();
        provider["baseUrl"] = json!(format!("http://{addr}/v1"));
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let response = f
        .client
        .post(format!("{}/v1/chat/completions", f.base))
        .json(&json!({"model":"oa/temporary","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 502);
    tokio::time::timeout(std::time::Duration::from_secs(3), close)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(f.models.get("oa/temporary").unwrap().fail_count, 1);
}
