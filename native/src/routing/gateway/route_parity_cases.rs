#[tokio::test]
async fn provider_route_policy_controls_real_socks_destinations() {
    use super::{native_inference as inf, native_keys::ClientKey};
    for case in [
        "direct",
        "retryUnavailable",
        "proxy",
        "failOff",
        "exhaustOff",
        "chainOff",
        "chainOn",
        "chainPaused",
        "chainDisabled",
        "unknown",
        "paused",
        "spread",
        "restricted",
        "missing",
        "disabled",
    ] {
        let hits_a = Arc::new(AtomicUsize::new(0));
        let hits_b = Arc::new(AtomicUsize::new(0));
        let a = spawn_mock_opencode(
            case == "exhaustOff" || case.starts_with("chain"),
            hits_a.clone(),
        )
        .await;
        let b = spawn_mock_opencode(false, hits_b.clone()).await;
        let sa = spawn_socks5_forwarder(a).await;
        let sb = spawn_socks5_forwarder(b).await;
        let key = json!({"id":"test","name":"test","value":"pg-fixture","enabled":true});
        let mut p = json!({"id":"a","kind":"openai","enabled":true,"baseUrl":format!("http://127.0.0.1:{a}")});
        match case {
            "paused" | "chainPaused" => {
                p["routes"] = json!({"ids":["pa"],"paused":["pa"],"backups":true})
            }
            "spread" => p["routes"] = json!({"ids":["pa","pb"],"spread":true}),
            "restricted" | "proxy" | "disabled" | "chainDisabled" => p["routeId"] = json!("pb"),
            "missing" => p["routeId"] = json!("deleted"),
            _ => {}
        }
        let settings = json!({"enabled":true,"retries":0,"timeoutMs":3000,"keys":[key],"routeId":if case=="failOff"||case=="exhaustOff"{"pa"}else{"direct"},"failover":case=="exhaustOff","exhaustedFailover":case=="failOff"||case=="paused","fallback":case=="chainOn",
         "chains":[{"name":"testchain","enabled":true,"models":["a/m","b/m"]}],
         "providers":[p,{"id":"b","kind":"openai","enabled":true,"baseUrl":format!("http://127.0.0.1:{b}")}],
         "routes":[{"id":"direct","kind":"direct","enabled":true},{"id":"pa","kind":"proxy","enabled":true,"url":format!("socks5://127.0.0.1:{}",if case=="failOff"{0}else{sa})},{"id":"pb","kind":"proxy","enabled":!matches!(case,"disabled"|"chainDisabled"),"only":if case=="restricted"{"free"}else{"openai"},"url":format!("socks5://127.0.0.1:{sb}")}]});
        let (st, _tmp) = make_test_state(settings).await;
        for id in ["a", "b"] {
            st.models.upsert(ModelRecord {
                id: format!("{id}/m"),
                upstream_id: "m".into(),
                provider_id: id.into(),
                state: if case == "retryUnavailable" {
                    super::model_registry::ModelState::Unavailable
                } else {
                    super::model_registry::ModelState::Available
                },
                api: "openai/chat".into(),
                ..Default::default()
            });
        }
        let asked = if case.starts_with("chain") {
            "testchain"
        } else if case == "unknown" {
            "unknown"
        } else {
            "a/m"
        };
        for i in 0usize..if case == "spread" { 4 } else { 1 } {
            let doc = json!({"model":asked,"messages":[{"role":"user","content":"fixture"}],"stream":false});
            let resp = inf::handle(
                &st,
                inf::Protocol::route("/v1/chat/completions").unwrap(),
                ClientKey::read(&key),
                &axum::http::HeaderMap::new(),
                axum::body::Body::from(doc.to_string()),
            )
            .await;
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            if case.starts_with("chain") {
                let rows = st.metrics.recent_logs(10);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].status, 200);
                assert_eq!(st.events.query(None, Some("requests"), 10).len(), 1);
                assert_eq!(
                    rows[0].detail.as_ref().unwrap()["attempts"]
                        .as_array()
                        .unwrap()
                        .len(),
                    if matches!(case, "chainOn" | "chainOff") {
                        2
                    } else {
                        1
                    }
                );
            }
            let (code, a, b) = match case {
                "direct" | "retryUnavailable" => (200, 1, 0),
                "proxy" => (200, 0, 1),
                "failOff" => (502, 0, 0),
                "exhaustOff" => (429, 1, 0),
                "chainOff" => (200, 1, 1),
                "chainOn" => (200, 1, 1),
                "chainPaused" | "chainDisabled" => (200, 0, 1),
                "unknown" => (404, 0, 0),
                "spread" => (200, (i + 2) / 2, i.div_ceil(2)),
                _ => (503, 0, 0),
            };
            assert_eq!(
                (
                    status.as_u16(),
                    hits_a.load(Ordering::SeqCst),
                    hits_b.load(Ordering::SeqCst)
                ),
                (code, a, b),
                "{case}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }
}
#[tokio::test]
async fn test_route_verifies_chat_and_rejects_disabled_providers() {
    let catalog = Arc::new(AtomicUsize::new(0));
    let chats = Arc::new(AtomicUsize::new(0));
    let c = catalog.clone();
    let h = chats.clone();
    let app = Router::new()
        .route(
            "/models",
            axum::routing::get(move || async move {
                c.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"data":[{"id":"demo:free"}]}))
            }),
        )
        .route(
            "/chat/completions",
            post(move || async move {
                h.fetch_add(1, Ordering::SeqCst);
                StatusCode::SERVICE_UNAVAILABLE
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut settings = json!({"enabled":true,"routeId":"direct","routes":[{"id":"direct","kind":"direct","enabled":true},{"id":"p","kind":"proxy","enabled":true,"url":"http://127.0.0.1:0"}],
    "providers":[{"id":"a","kind":"openai","enabled":true,"baseUrl":base},{"id":"b","kind":"openai","enabled":false,"baseUrl":base},{"id":"k","kind":"kilo","enabled":true,"baseUrl":base}]});
    let (state, _dir) = make_test_state(settings.clone()).await;
    for id in ["a", "b", "k"] {
        let (status, res) =
            super::native_route_test::handle(&state, &json!({"id":"direct","providerId":id})).await;
        if id == "b" {
            assert_eq!(status, 400);
            assert_eq!(catalog.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(res["status"], 503);
            assert_ne!(res["chat"], "ok");
        }
        assert_eq!(chats.load(Ordering::SeqCst), if id == "k" { 2 } else { 1 });
    }
    settings["providers"][0]["routes"] = json!({"ids":["p"],"paused":["p"]});
    settings["providers"][0]["routeId"] = json!("p");
    let deleted = super::admin_crud::delete_route(&mut settings, "p");
    assert!(deleted.is_err());
    let settings = json!({"routeId":"r","zai":{"poolMode":"single"},"routes":[{"id":"r","kind":"relay","enabled":true},{"id":"direct","kind":"direct","enabled":true}]});
    assert_eq!(
        plan_routes_for_provider(&settings, &json!({}), "zai", now_ms(), &AtomicUsize::new(0))
            .unwrap(),
        vec!["direct"]
    );
}
#[tokio::test]
async fn catalog_preserves_health_and_advertised_capabilities() {
    use super::{compatible_exit::Exit, native_catalog_sync::sync_openai_compat_models_via_exit};
    let app=Router::new().route("/models",axum::routing::get(||async {axum::Json(json!({"data":[{"id":"demo","context_length":7777,"tool_call":true,"input_modalities":["image","text"]}]}))}));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let models = ModelRegistry::default();
    let client = reqwest::Client::new();
    for i in 0..2 {
        sync_openai_compat_models_via_exit(
            &client,
            &Exit::Direct {},
            &models,
            "a",
            &base,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let m = models.get("a/demo").unwrap();
        assert!(m.tools);
        assert_eq!(m.images, Some(true));
        assert_eq!(m.context, 7777);
        if i > 0 {
            assert_eq!(m.priority, 7);
            assert_eq!(m.state, super::model_registry::ModelState::Cooldown);
        }
        models.set_priority("a/demo", 7);
        models.pause_provider("a", 9999999999999., "resting");
    }
}

#[tokio::test]
async fn custom_server_session_round_trip() {
    let deleted = Arc::new(AtomicUsize::new(0));
    let counter = deleted.clone();
    let app = Router::new()
        .route(
            "/session",
            post(|headers: axum::http::HeaderMap| async move {
                assert!(
                    headers["authorization"]
                        .to_str()
                        .unwrap()
                        .starts_with("Basic ")
                );
                axum::Json(json!({"id":"ses_1"}))
            }),
        )
        .route(
            "/session/ses_1/message",
            post(
                |axum::Json(body): axum::Json<serde_json::Value>| async move {
                    assert_eq!(
                        body["model"],
                        json!({"providerID":"vendor","modelID":"demo"})
                    );
                    axum::Json(json!({"parts":[{"type":"text","text":"ok"}]}))
                },
            ),
        )
        .route(
            "/session/ses_1",
            axum::routing::delete(move || async move {
                counter.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (state, _dir) =
        make_test_state(json!({"enabled":true,"providers":[],"keys":[],"routes":[]})).await;
    let result = super::native_route_test::probe_chat(
        &state,
        super::compatible_exit::Exit::Direct {},
        &ModelRecord {
            upstream_id: "vendor/demo".into(),
            ..Default::default()
        },
        &json!({"kind":"opencode","baseUrl":base,"apiKey":"fixture"}),
        now_ms(),
    )
    .await;
    assert_eq!(result.1, "ok");
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn propagates_wait_for_all_client_formats() {
    use super::{native_inference as inf, native_keys::ClientKey};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/chat/completions",
        axum::routing::post(|| async {
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "123")],
                "busy",
            )
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for path in [
        "/v1/chat/completions",
        "/v1/messages",
        "/v1/completions",
        "/v1/responses",
    ] {
        let key = json!({"id":"k","value":"pg-fixture","enabled":true});
        let (st,_tmp)=make_test_state(json!({"providers":[{"id":"a","kind":"openai","enabled":true,"baseUrl":base}],"keys":[key],"cooldowns":true,"routes":[{"id":"direct","enabled":true,"kind":"direct"}],"routeId":"direct","enabled":true})).await;
        st.models.upsert(ModelRecord {
            id: "a/m".into(),
            provider_id: "a".into(),
            upstream_id: "m".into(),
            ..Default::default()
        });
        let mut doc = json!({"model":"a/m","max_tokens":5});
        match path {
            "/v1/completions" => doc["prompt"] = json!("hi"),
            "/v1/responses" => doc["input"] = json!("hi"),
            _ => doc["messages"] = json!([{"role":"user","content":"hi"}]),
        }
        let start = now_ms();
        let resp = inf::handle(
            &st,
            inf::Protocol::route(path).unwrap(),
            ClientKey::read(&key),
            &axum::http::HeaderMap::new(),
            axum::body::Body::from(doc.to_string()),
        )
        .await;
        assert_eq!(resp.status(), 429, "{path}");
        assert_eq!(resp.headers()["retry-after"], "123");
        assert!(st.models.all()[0].cooldown_until >= (start + 123000) as f64);
    }
    task.abort();
}

#[tokio::test]
async fn auto_skips_other_models_at_a_limited_provider_before_counting_attempts() {
    use super::{native_inference as inf, native_keys::ClientKey};
    let failed = Arc::new(AtomicUsize::new(0));
    let good = Arc::new(AtomicUsize::new(0));
    let hits = failed.clone();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let router = Router::new().route(
        "/chat/completions",
        post(move || {
            hits.fetch_add(1, Ordering::SeqCst);
            async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "PROMOTION_MODEL_LIMIT_REACHED",
                )
            }
        }),
    );
    tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    let b = spawn_mock_opencode(false, good.clone()).await;
    let proxy = spawn_socks5_forwarder(port).await;
    let key = json!({"id":"test","name":"test","value":"pg-fixture","enabled":true});
    let (state,_tmp) = make_test_state(json!({
        "enabled":true,"retries":0,"timeoutMs":3000,"keys":[key],"routeId":"direct","fallback":true,
        "exhaustedFailover":false,"failover":false,"strategy":"single",
        "providers":[
            {"id":"kilo","kind":"kilo","enabled":true,"routeId":"fixture-kilo","baseUrl":format!("http://127.0.0.1:{port}")},
            {"id":"b","kind":"openai","enabled":true,"baseUrl":format!("http://127.0.0.1:{b}")}
        ],
        "routes":[{"id":"direct","kind":"direct","enabled":true},
                  {"id":"fixture-kilo","kind":"proxy","enabled":true,"url":format!("socks5://127.0.0.1:{proxy}")}]
    })).await;
    for (i, p) in ["kilo", "kilo", "kilo", "b"].iter().enumerate() {
        state.models.upsert(ModelRecord {
            id: format!("{p}/m{i}"),
            upstream_id: format!("m{i}"),
            provider_id: p.to_string(),
            state: super::model_registry::ModelState::Available,
            latency: (10 + i) as _,
            api: "openai/chat".into(),
            ..Default::default()
        });
    }
    let body = json!({"model":"auto:fast","messages":[{"role":"user","content":"fixture"}],"stream":false});
    let resp = inf::handle(
        &state,
        inf::Protocol::route("/v1/chat/completions").unwrap(),
        ClientKey::read(&key),
        &axum::http::HeaderMap::new(),
        axum::body::Body::from(body.to_string()),
    )
    .await;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    assert_eq!(
        (
            status,
            failed.load(Ordering::SeqCst),
            good.load(Ordering::SeqCst)
        ),
        (StatusCode::OK, 1, 1),
        "{}",
        String::from_utf8_lossy(&bytes)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guarded_route_probe_fits_default_worker_stack() {
    let hits = Arc::new(AtomicUsize::new(0));
    let port = spawn_mock_opencode(false, hits.clone()).await;
    let (state, _dir) = make_test_state(json!({
        "enabled":true, "routeId":"direct",
        "providers":[{"id":"opencode","kind":"free","enabled":true}],
        "routes":[{"id":"direct","kind":"direct","enabled":true}]
    }))
    .await;
    state.providers.opencode.set_loopback_chat_port(port);
    state.models.upsert(ModelRecord {
        id: "opencode/fixture".into(),
        provider_id: "opencode".into(),
        upstream_id: "fixture".into(),
        api: "openai/chat".into(),
        state: super::model_registry::ModelState::Available,
        ..Default::default()
    });
    let task = super::native_server::dispatch(
        axum::extract::State(state.clone()),
        axum::extract::Request::default(),
    );
    let bytes = size_of_val(&task);
    eprintln!("dispatch future {bytes} bytes");
    assert!(bytes < 16 * 1024, "dispatch future grew to {bytes} bytes");
    drop(task);

    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(socket, super::native_server::router(state))
            .await
            .unwrap()
    });
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}/admin/routes/test"))
        .bearer_auth("tok")
        .json(&json!({"id":"direct","providerId":"opencode"}))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let result: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "{result}");
    assert_eq!(result["chat"], "ok", "{result}");
}

#[tokio::test]
async fn direct_probe_distinguishes_rate_limits_and_recovers_on_a_real_answer() {
    use super::{compatible_exit::Exit, native_route_test};
    let config = json!({"id":"opencode","kind":"free","enabled":true});
    let (state,_dir) = make_test_state(json!({
        "enabled":true,"routeId":"direct","providers":[config],
        "routes":[{"id":"direct","kind":"direct","enabled":true,"status":"used-up","exhaustedUntil":42}]
    })).await;
    state.models.upsert(ModelRecord {
        id: "opencode/fixture".into(),
        provider_id: "opencode".into(),
        upstream_id: "fixture".into(),
        api: "openai/chat".into(),
        state: super::model_registry::ModelState::Available,
        ..Default::default()
    });
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    state
        .providers
        .opencode
        .set_loopback_chat_port(socket.local_addr().unwrap().port());
    let app = Router::new().route(
        "/chat/completions",
        post(|| async {
            (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(
                    json!({"error":{"type":"rate_limit_error","message":"Too many requests"}}),
                ),
            )
        }),
    );
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let request = json!({"id":"direct","providerId":"opencode"});
    let root = &state.backend.state_dir;
    let route = || crate::storage::load_settings(root).unwrap()["routes"][0].clone();
    let probe = || native_route_test::handle(&state, &request);
    let verify = || {
        native_route_test::verify_opencode_exit(
            &state,
            Exit::Direct {},
            &config,
            "opencode",
            super::native_keys::now_ms(),
            None,
        )
    };
    let (_, doc) = probe().await;
    assert_eq!(doc["status"], 429, "{doc}");
    assert_eq!(doc["chat"], "busy");
    assert_eq!(route()["status"], "HTTP 429 · Rate limited");
    assert_eq!(verify().await, None);
    for limited in [true, false] {
        let port = spawn_mock_opencode(limited, Arc::new(AtomicUsize::new(0))).await;
        state.providers.opencode.set_loopback_chat_port(port);
        let (_, reply) = probe().await;
        assert_eq!(
            reply["chat"],
            if limited { "used-up" } else { "ok" },
            "{reply}"
        );
        assert_eq!(verify().await, Some(!limited));
    }
    assert_eq!(route()["status"], "healthy");
    assert!(route().get("exhaustedUntil").is_none());
}

#[tokio::test]
async fn route_test_refuses_invalid_targets_before_dispatch_and_describes_failed_connections() {
    let capture = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", capture.local_addr().unwrap());
    let settings = json!({"enabled":true,"routeId":"direct","routes":[{"id":"direct","kind":"direct","enabled":true},{"id":"dead","kind":"proxy","enabled":true,"url":"http://127.0.0.1:0"},{"id":"off","kind":"proxy","enabled":false,"url":base},{"id":"worker","kind":"relay","enabled":true,"only":"kilo","url":base}],
 "providers":[{"id":"a","kind":"openai","enabled":true,"baseUrl":base},{"id":"b","kind":"openai","enabled":false,"baseUrl":base}]});
    let (state, _dir) = make_test_state(settings).await;
    for req in [
        json!({}),
        json!({"id":null}),
        json!({"id":123}),
        json!({"id":{}}),
        json!({"id":""}),
        json!({"id":"off"}),
        json!({"id":"worker"}),
        json!({"id":"direct","providerId":"b"}),
        json!({"id":"direct","providerId":"missing"}),
    ] {
        assert_eq!(
            super::native_route_test::handle(&state, &req).await.0,
            400,
            "{req}"
        );
    }
    assert_eq!(
        super::native_route_test::handle(&state, &json!({"id":"missing"}))
            .await
            .0,
        404
    );
    let (status, body) =
        super::native_route_test::handle(&state, &json!({"id":"dead","providerId":"a"})).await;
    assert_eq!(status, 502, "{body}");
    assert_eq!(body["error"]["type"], "route_unreachable");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Could not connect")
    );
    assert!(futures_util::FutureExt::now_or_never(capture.accept()).is_none());
}
