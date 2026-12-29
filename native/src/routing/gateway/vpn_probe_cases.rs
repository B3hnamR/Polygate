// Both SOCKS listeners forward to loopback fixtures, never to a live provider.
struct ProbeCleanup;
impl Drop for ProbeCleanup {
    fn drop(&mut self) {
        native_surfshark::clear_test_instances();
        super::native_psiphon::clear_test_instances();
    }
}

#[tokio::test]
async fn dashboard_counts_private_surfshark_regions_without_exposing_credentials() {
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    native_surfshark::set_test_instances(vec![
        ("de-ber".into(), 4101, "192.0.2.1".into()),
        ("uk-lon".into(), 4102, "192.0.2.2".into()),
    ]);
    let (state, _dir) = make_test_state(json!({
        "providers":[], "enabled":true,
        "routes":[{"id":"surfshark","kind":"proxy","enabled":true}],
        "surfshark":{"enabled":true,"regions":["de-ber","uk-lon"],"privateKey":"secret-fixture",
                     "spent":{"192.0.2.1":now_ms()+60000}}
    }))
    .await;
    let req = axum::http::Request::builder()
        .uri("/admin/state")
        .header("host", "127.0.0.1")
        .header("authorization", "Bearer tok")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = super::native_server::dispatch(axum::extract::State(state), req).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!doc.to_string().contains("secret-fixture"));
    assert!(doc["settings"].get("surfshark").is_none());
    assert_eq!(
        doc["vpn"]["surfshark"]["regions"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        doc["routeInfo"]["surfshark"]["detail"],
        "1/2 locations ready for OpenCode Free"
    );
}

#[tokio::test]
async fn group_tests_are_isolated_and_distinguish_provider_wide_refusals() {
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    for (group, regions) in [
        ("surfshark", ["de-ber", "uk-lon"]),
        ("psiphon", ["DE", "GB"]),
    ] {
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));
        let a = spawn_socks5_forwarder(spawn_mock_opencode(true, first.clone()).await).await;
        let b = spawn_socks5_forwarder(spawn_mock_opencode(true, second.clone()).await).await;
        let configure = |other| {
            let rows = vec![
                (regions[0].into(), a, "192.0.2.1".into()),
                (regions[1].into(), other, "192.0.2.2".into()),
            ];
            if group == "psiphon" {
                super::native_psiphon::set_test_instances(rows);
            } else {
                native_surfshark::set_test_instances(rows);
            }
        };
        configure(b);
        let (state,_dir) = make_test_state(json!({
            "enabled":true,"providers":[{"id":"opencode","kind":"free","enabled":true}],
            "routes":[{"id":group,"kind":"proxy","url":format!("{group}://local"),"enabled":true}],
            (group):{"enabled":true,"regions":regions,"renew":false,"kiloSpent":{"192.0.2.2":now_ms()+60000}}
        })).await;
        state.providers.opencode.set_loopback_chat_port(9);
        state.models.upsert(ModelRecord {
            id: "opencode/fixture".into(),
            provider_id: "opencode".into(),
            upstream_id: "fixture".into(),
            api: "openai/chat".into(),
            state: super::model_registry::ModelState::Available,
            ..Default::default()
        });
        let request = json!({"id":group,"providerId":"opencode"});
        let probe = || super::native_route_test::handle(&state, &request);
        let settings = || crate::storage::load_settings(&state.backend.state_dir).unwrap();
        let (_, reply) = probe().await;
        assert!(
            first.load(Ordering::SeqCst) > 0 && second.load(Ordering::SeqCst) > 0,
            "{group}: {reply}"
        );
        assert_eq!(reply["chat"], "provider-limit", "{group}: {reply}");
        assert_eq!(reply["status"], 429);
        assert_eq!(reply["ok"], false);
        assert!(settings()[group]["spent"].is_null());
        let answered = Arc::new(AtomicUsize::new(0));
        configure(spawn_socks5_forwarder(spawn_mock_opencode(false, answered.clone()).await).await);
        let (_, mixed) = probe().await;
        assert_eq!(mixed["chat"], "ok", "{group}: {mixed}");
        assert_eq!(mixed["regions"][0]["chat"], "used-up");
        assert_eq!(mixed["regions"][1]["chat"], "ok");
        assert_eq!(answered.load(Ordering::SeqCst), 1);
        assert!(spent_until_for(&settings(), group, "192.0.2.1", now_ms()) > 0);
        assert!(settings()[group]["kiloSpent"]["192.0.2.2"].is_number());
    }
}

#[tokio::test]
async fn mixed_group_probes_clear_stale_marks_and_leave_the_route_usable() {
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    for (group, name, ids, unit) in [
        ("surfshark", "Surfshark", ["de-fra", "fr-par", "nl-ams"], "locations"),
        ("psiphon", "Psiphon", ["DE", "FR", "NL"], "regions"),
    ] {
        let mut rows = vec![];
        let mut counts = vec![];
        for (index, id) in ids.iter().enumerate() {
            let hits = Arc::new(AtomicUsize::new(0));
            let port = spawn_mock_opencode(index == 0, hits.clone()).await;
            rows.push((id.to_string(), spawn_socks5_forwarder(port).await, format!("192.0.2.{}",index+1)));
            counts.push(hits);
        }
        if group == "psiphon" {
            super::native_psiphon::set_test_instances(rows);
        } else {
            native_surfshark::set_test_instances(rows);
        }
        let until = now_ms()+60_000;
        let (state,_dir) = make_test_state(json!({
            "enabled":true,"providers":[{"id":"opencode","kind":"free","enabled":true}],
            "routes":[{"id":group,"name":name,"kind":"proxy","url":format!("{group}://local"),"enabled":true}],
            (group):{"enabled":true,"regions":ids,"renew":false,"spent":{"192.0.2.2":until},"kiloSpent":{"192.0.2.2":until}}
        })).await;
        state.providers.opencode.set_loopback_chat_port(9);
        state.models.upsert(ModelRecord {
            id: "opencode/fixture".into(),
            provider_id: "opencode".into(),
            upstream_id: "fixture".into(),
            api: "openai/chat".into(),
            state: super::model_registry::ModelState::Available,
            ..Default::default()
        });
        let (code, result) = super::native_route_test::handle(&state,&json!({"id":group,"providerId":"opencode"})).await;
        assert_eq!(code,StatusCode::OK);
        assert_eq!(result["chat"],"ok","{result}");
        assert_eq!(result["summary"],format!("{name}: 2 of 3 {unit} answered ({}, {}); {} is used up.",ids[1],ids[2],ids[0]));
        for (index, hits) in counts.iter().enumerate() {
            assert!(hits.load(Ordering::SeqCst)>0);
            assert_eq!(result["regions"][index]["region"],ids[index]);
            assert_eq!(result["regions"][index]["chat"],if index==0 {"used-up"} else {"ok"});
        }
        let after = crate::storage::load_settings(&state.backend.state_dir).unwrap();
        assert!(spent_until_for(&after,group,"192.0.2.1",now_ms())>now_ms()+3_600_000);
        assert_eq!(spent_until_for(&after,group,"192.0.2.2",now_ms()),0);
        assert_eq!(after[group]["kiloSpent"]["192.0.2.2"],until);
        assert_eq!(after["routes"][0]["exhaustedUntil"].as_u64().unwrap_or(0),0);
    }
}

#[tokio::test]
async fn successful_kilo_group_check_clears_only_the_tested_service() {
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new()
        .route("/models", axum::routing::get(|| async {
            axum::Json(json!({"data":[{"id":"fixture:free","isFree":true}]}))
        }))
        .route("/chat/completions", post(|| async {
            ( [("content-type","text/event-stream")],
              "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n" )
        }));
    tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    for (group, id) in [("surfshark", "de-fra"), ("psiphon", "DE")] {
        let rows = vec![(id.into(), spawn_socks5_forwarder(port).await,"192.0.2.1".into())];
        if group == "psiphon" {
            super::native_psiphon::set_test_instances(rows);
        } else {
            native_surfshark::set_test_instances(rows);
        }
        let until = now_ms()+60_000;
        let (state,_dir) = make_test_state(json!({
            "enabled":true,"providers":[{"id":"kilo","kind":"kilo","enabled":true,"baseUrl":"http://127.0.0.1:1"}],
            "routes":[{"id":group,"kind":"proxy","url":format!("{group}://local"),"enabled":true}],
            (group):{"enabled":true,"regions":[id],"renew":false,"spent":{"192.0.2.1":until},"kiloSpent":{"192.0.2.1":until}}
        })).await;
        let (_,reply) = super::native_route_test::handle(&state,&json!({"id":group,"providerId":"kilo"})).await;
        assert_eq!(reply["chat"],"ok","{reply}");
        let after = crate::storage::load_settings(&state.backend.state_dir).unwrap();
        assert_eq!(spent_until_for(&after,group,"192.0.2.1",now_ms()),until);
        assert!(after[group]["kiloSpent"]["192.0.2.1"].is_null());
    }
}
