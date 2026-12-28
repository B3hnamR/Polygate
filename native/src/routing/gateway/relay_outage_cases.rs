#[tokio::test]
async fn relay_platform_outages_rest_only_with_an_eligible_backup() {
    for case in [
        "disabled", "only", "generic", "marked", "daily", "paused", "working",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));
        let hits = first.clone();
        let backups = second.clone();
        let success = || {
            axum::Json(
                json!({"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}),
            )
        };
        let app = Router::new()
            .route(
                "/one",
                post(move || async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    match case {
                        "working" => {
                            ([("x-relay-runtime", "cloudflare-worker")], success()).into_response()
                        }
                        "marked" => (
                            StatusCode::PAYMENT_REQUIRED,
                            [("x-relay-runtime", "bun")],
                            "DEPLOYMENT_DISABLED",
                        )
                            .into_response(),
                        "generic" => (StatusCode::SERVICE_UNAVAILABLE, "platform unavailable")
                            .into_response(),
                        "daily" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after", "300")],
                            "error code: 1027",
                        )
                            .into_response(),
                        "paused" => (
                            StatusCode::SERVICE_UNAVAILABLE,
                            [("server", "Netlify")],
                            "Site paused due to usage limits",
                        )
                            .into_response(),
                        _ => (
                            StatusCode::PAYMENT_REQUIRED,
                            "Payment required\nDEPLOYMENT_DISABLED\nfra1::private",
                        )
                            .into_response(),
                    }
                }),
            )
            .route(
                "/two",
                post(move || async move {
                    backups.fetch_add(1, Ordering::SeqCst);
                    success()
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let key = json!({"id":"test","value":"pg-fixture","enabled":true});
        let standby = !matches!(case, "only" | "generic" | "marked" | "working");
        let (st,_tmp)=make_test_state(json!({
            "enabled":true,"routeId":"one","retries":2,"keys":[key],"failover":true,"exhaustedFailover":false,
            "providers":[{"id":"own","kind":"openai","enabled":true,"baseUrl":"https://provider.invalid/v1"}],
            "routes":[{"id":"one","kind":"relay","url":format!("{base}/one"),"enabled":true,"token":"fixture","status":"previous failure","failures":2},
                      {"id":"two","kind":"relay","url":format!("{base}/two"),"enabled":standby,"token":"fixture"}]
        })).await;
        let start = now_ms();
        let response = relay_policy_request(&st, &key, "own/fixture").await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&bytes);
        let settings = crate::storage::load_settings(&st.backend.state_dir).unwrap();
        assert_eq!(settings["routeId"], "one");
        let records = st.metrics.recent_logs(1);
        let attempts = &records[0].detail.as_ref().unwrap()["attempts"];
        assert_eq!(attempts[0]["relay"],true);
        assert_eq!(attempts[0]["platformStatus"].is_number(),!matches!(case,"working"|"marked"));
        if standby { assert_eq!(attempts[1]["route"], "two"); }
        let row = &settings["routes"][0];
        let until = row["cooldownUntil"].as_u64().unwrap_or_default();
        assert_eq!(first.load(Ordering::SeqCst), 1, "{case} {body}");
        assert_eq!(
            second.load(Ordering::SeqCst),
            usize::from(standby),
            "{case} {body}"
        );
        assert!(!body.contains("fra1::"));
        if standby {
            assert_eq!(status, 200, "{case} {body}");
            if case == "daily" {
                assert_eq!(until % 86_400_000, 0);
                assert!(until > start);
            } else {
                assert!(until >= start + 21_600_000);
            }
            assert!(row["status"].as_str().unwrap().contains(match case {
                "daily" => "Cloudflare",
                "paused" => "Netlify",
                _ => "Vercel",
            }));
            let plan = |now| {
                super::native_route_plan::plan(
                    &settings,
                    &settings["providers"][0],
                    "openai",
                    now,
                    &AtomicUsize::new(0),
                    "own/fixture",
                    true,
                )
                .unwrap()
            };
            assert_eq!(plan(until - 1)[0], "two");
            assert_eq!(plan(until)[0], "one");
        } else {
            assert_eq!(until, 0);
            if case == "marked" {
                assert_eq!(status, 402, "{body}");
            } else if case == "working" {
                assert_eq!(status, 200);
            } else {
                assert_eq!(status, 503, "{case} {body}");
                assert!(body.contains("route_unavailable"), "{body}");
                if case == "only" {
                    assert!(body.contains("Vercel has switched off"));
                }
                assert_eq!(row["failures"], 2);
                assert_eq!(row["status"], "previous failure");
                assert_eq!(st.models.get("own/fixture").unwrap().fail_count, 0);
            }
        }
        server.abort();
    }
}

#[test]
fn resting_relay_obeys_provider_restrictions_and_explicit_pins() {
    let mut settings = json!({"routeId":"rest","allowDirect":false,"rotate":false,"failover":true,
        "routes":[{"id":"rest","kind":"relay","enabled":true,"cooldownUntil":10000},
        {"id":"restricted","kind":"relay","only":"kilo","enabled":true},
        {"id":"direct","kind":"direct","enabled":true},
        {"id":"other","kind":"relay","enabled":true,"cooldownUntil":10000}]});
    let plan = |s: &serde_json::Value, p: serde_json::Value, kind| {
        super::native_route_plan::plan(s, &p, kind, 100, &AtomicUsize::new(0), "m", true)
    };
    assert!(plan(&settings, json!({}), "free").is_err());
    assert_eq!(plan(&settings, json!({}), "kilo").unwrap()[0], "restricted");
    assert!(plan(&settings, json!({"routeId":"rest"}), "kilo").is_err());
    settings["failover"] = json!(false);
    assert!(plan(&settings, json!({}), "kilo").is_err());
}

#[tokio::test]
async fn relay_redirect_is_not_followed_and_only_reports_public_destination() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let location = format!("{base}/blocked?private=example#token");
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let redirects = hits.clone();
    let app = Router::new()
        .route(
            "/one",
            post(move |headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["x-relay-key"], "fixture");
                calls.fetch_add(1, Ordering::SeqCst);
                (StatusCode::FOUND, [("location", location)])
            }),
        )
        .fallback(move || async move {
            redirects.fetch_add(1, Ordering::SeqCst);
            "unexpected redirect"
        });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let key = json!({"id":"test","value":"pg-fixture","enabled":true});
    let (st,_tmp)=make_test_state(json!({
        "enabled":true,"routeId":"one","retries":0,"keys":[key],
        "providers":[{"id":"own","kind":"openai","enabled":true,"baseUrl":"https://provider.invalid/v1"}],
        "routes":[{"id":"one","kind":"relay","url":format!("{base}/one"),"enabled":true,"token":"fixture"}]
    })).await;
    let response = relay_policy_request(&st, &key, "own/fixture").await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(response.status(), 503);
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let message = String::from_utf8_lossy(&bytes);
    assert!(
        message.contains("127.0.0.1/blocked (HTTP 302)") && message.contains("may be blocked"),
        "{message}"
    );
    assert!(!message.contains("private") && !message.contains("#token"));
    server.abort();
}
