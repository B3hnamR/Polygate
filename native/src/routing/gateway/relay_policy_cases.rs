// Request-level regression cases using the native gateway and disposable loopback exits.
async fn relay_policy_request(
    st: &StandaloneState,
    key: &serde_json::Value,
    model: &str,
) -> axum::response::Response {
    use super::{native_inference as inf, native_keys::ClientKey};
    let (provider, upstream) = model.split_once('/').unwrap();
    st.models.upsert(ModelRecord {
        id: model.into(),
        provider_id: provider.into(),
        upstream_id: upstream.into(),
        api: "openai/chat".into(),
        state: super::model_registry::ModelState::Available,
        ..Default::default()
    });
    let body =
        json!({"model":model,"messages":[{"role":"user","content":"hello"}],"max_tokens":12});
    inf::handle(
        st,
        inf::Protocol::route("/v1/chat/completions").unwrap(),
        ClientKey::read(key),
        &axum::http::HeaderMap::new(),
        axum::body::Body::from(body.to_string()),
    )
    .await
}

#[tokio::test]
async fn relay_wait_is_scoped_to_kilo_only_with_address_evidence() {
    for (kind, allowed) in [("kilo", true), ("openai", false)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let hits = count.clone();
        let app = Router::new().route("/one",post(||async {
            (StatusCode::TOO_MANY_REQUESTS,[("retry-after","456"),("x-relay-runtime","bun 1.4"),("x-relay-instance","a")],"PROMOTION_MODEL_LIMIT_REACHED")
        })).route("/two",post(move ||async move {
            hits.fetch_add(1,Ordering::SeqCst);
            axum::Json(json!({"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
        }));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let key = json!({"id":"test","value":"pg-fixture","enabled":true});
        let id = format!("r-{kind}-one");
        let (st,_tmp) = make_test_state(json!({
            "enabled":true,"cooldowns":true,"keys":[key],"routeId":id,"retries":0,
            "providers":[{"id":kind,"kind":kind,"enabled":true,"baseUrl":"https://provider.example/v1","routes":{"ids":[id,"r-two"]}}],
            "routes":[{"id":id,"enabled":true,"kind":"relay","url":format!("{base}/one"),"token":"fixture"},
                      {"id":"r-two","enabled":true,"kind":"relay","url":format!("{base}/two"),"token":"fixture"}]
        })).await;
        let resp = relay_policy_request(&st, &key, &format!("{kind}/fixture")).await;
        assert_eq!(resp.status(), if allowed { 200 } else { 429 }, "{kind}");
        assert_eq!(count.load(Ordering::SeqCst), usize::from(allowed));
        if !allowed {
            assert_eq!(resp.headers()["retry-after"], "456");
        }
        assert!(
            crate::storage::load_settings(&st.backend.state_dir).unwrap()["routes"][0]
                .get("exhaustedUntil")
                .is_none()
        );
        task.abort();
    }
}

#[tokio::test]
async fn direct_free_wait_requires_a_matching_check_before_switching() {
    for confirmed in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let attempts = Arc::new(AtomicUsize::new(0));
        let hits = attempts.clone();
        let app = Router::new().route(
            "/chat/completions",
            post(move || {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                async move {
                    let text = if n < 2 || confirmed {
                        "Free usage limit reached"
                    } else {
                        "Busy"
                    };
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", if n < 2 { "321" } else { "2" })],
                        axum::Json(json!({"error":{"message":text}})),
                    )
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let backup = Arc::new(AtomicUsize::new(0));
        let proxy = spawn_socks5_forwarder(spawn_mock_opencode(false, backup.clone()).await).await;
        let key = json!({"id":"test","value":"pg-fixture","enabled":true});
        let (st,_tmp) = make_test_state(json!({
            "enabled":true,"cooldowns":true,"keys":[key],"routeId":"direct","retries":0,
            "providers":[{"id":"opencode","kind":"free","enabled":true}],
            "routes":[{"id":"direct","enabled":true,"kind":"direct"},
                      {"id":"b","enabled":true,"kind":"proxy","url":format!("socks5://127.0.0.1:{proxy}")}]
        })).await;
        st.providers.opencode.set_loopback_chat_port(port);
        let before = now_ms();
        let resp = relay_policy_request(&st, &key, "opencode/fixture").await;
        // The protected transport performs one internal retry for each 429.
        assert_eq!(attempts.load(Ordering::SeqCst), 4);
        let saved = crate::storage::load_settings(&st.backend.state_dir).unwrap();
        let until = saved["routes"][0]["exhaustedUntil"]
            .as_u64()
            .unwrap_or_default();
        assert_eq!(resp.status(), if confirmed { 200 } else { 429 });
        assert_eq!(backup.load(Ordering::SeqCst), usize::from(confirmed));
        if confirmed {
            assert!(until >= before + 321000);
            assert!(st.models.all()[0].cooldown_until <= now_ms() as f64);
        } else {
            assert_eq!(until, 0);
            assert_eq!(resp.headers()["retry-after"], "321");
        }
        task.abort();
    }
}

#[tokio::test]
async fn relay_instance_conflict_with_failed_rotate_still_marks_exhausted_for_backup() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let backup_hits = Arc::new(AtomicUsize::new(0));
    let hits = backup_hits.clone();
    let app = Router::new()
        .route(
            "/one",
            axum::routing::get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "rotate failed") })
                .post(|| async {
                    (
                        StatusCode::CONFLICT,
                        [
                            ("x-relay-runtime", "bun 1.4"),
                            ("x-relay-instance", "inst-a"),
                            ("x-relay-rotate", "1"),
                            ("x-relay-egress", "1.2.3.4"),
                        ],
                        axum::Json(json!({"error":"The address of this instance is used up"})),
                    )
                }),
        )
        .route(
            "/two",
            post(move || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
                }
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let key = json!({"id":"test","value":"pg-fixture","enabled":true});
    let (st, _tmp) = make_test_state(json!({
        "enabled":true,"routeId":"r-one","retries":0,"relayRotations":1,
        "keys":[key],"cooldowns":true,
        "providers":[{"id":"opencode","kind":"free","enabled":true,"routes":{"ids":["r-one"],"backups":true}}],
        "routes":[{"id":"r-one","enabled":true,"kind":"relay","url":format!("{base}/one"),"token":"fixture"},
                  {"id":"r-two","enabled":true,"kind":"relay","url":format!("{base}/two"),"token":"fixture"}]
    })).await;
    let resp = relay_policy_request(&st, &key, "opencode/fixture").await;
    assert_eq!(resp.status(), 200);
    assert_eq!(backup_hits.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn netlify_style_relay_without_instance_verifies_limit_and_fails_over() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let backup_hits = Arc::new(AtomicUsize::new(0));
    let hits = backup_hits.clone();
    let app = Router::new()
        .route(
            "/one",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("x-relay-runtime", "node-bun-ciphers v20.11.0"), ("content-type", "application/json")],
                    axum::Json(json!({"error":{"type":"FreeUsageLimitError","message":"Free usage limit reached"}})),
                )
            }),
        )
        .route(
            "/two",
            post(move || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
                }
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let key = json!({"id":"test","value":"pg-fixture","enabled":true});
    let (st, _tmp) = make_test_state(json!({
        "enabled":true,"routeId":"r-one","retries":0,"relayRotations":1,
        "keys":[key],"cooldowns":true,
        "providers":[{"id":"opencode","kind":"free","enabled":true,"routes":{"ids":["r-one"],"backups":true}}],
        "routes":[{"id":"r-one","enabled":true,"kind":"relay","url":format!("{base}/one"),"token":"fixture"},
                  {"id":"r-two","enabled":true,"kind":"relay","url":format!("{base}/two"),"token":"fixture"}]
    })).await;
    let resp = relay_policy_request(&st, &key, "opencode/fixture").await;
    assert_eq!(resp.status(), 200);
    assert_eq!(backup_hits.load(Ordering::SeqCst), 1);
    task.abort();
}
