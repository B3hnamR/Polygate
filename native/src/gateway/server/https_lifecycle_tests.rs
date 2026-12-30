use super::*;
use crate::gateway::native_tls_server as tls;

#[tokio::test]
async fn gateway_stop_and_restart_cancel_pending_startup_and_renewal_timers() {
    let _guard = tls::TEST_RUNTIME.lock().await;
    assert_eq!(FIRST_CHECK.as_secs(), 30);
    assert_eq!(CHECK_INTERVAL.as_secs(), 21600);
    let root = tempfile::tempdir().unwrap();
    for mode in ["off", "manual", "custom", "domain", "acme", "ip"] {
        assert_eq!(
            managed_renewal_due(root.path(), &json!({"mode":mode,"expiresAt":100*DAY_MS}), 0),
            matches!(mode, "domain" | "ip" | "acme")
        );
    }
    for (days, boundary) in [(90, 60), (6, 4), (2, 1)] {
        let cert = Some((0, days * DAY_MS));
        assert!(!renewal_due(cert, boundary * DAY_MS));
        assert!(renewal_due(cert, boundary * DAY_MS + 1));
        assert!(renewal_due(cert, days * DAY_MS));
    }
    {
        let _busy = ISSUANCE.lock().await;
        let (status, body) =
            native_acme::renew_from_settings(&reqwest::Client::new(), root.path()).await;
        assert_eq!(status, 409);
        assert!(body["error"].as_str().unwrap().contains("already running"));
    }
    std::fs::write(root.path().join("vault.key"), [0x76; 32]).unwrap();
    let settings = json!({"providers":[],"https":{"mode":"off"}});
    crate::storage::save_settings(root.path(), settings.clone()).unwrap();
    let spawn = || {
        spawn_auto_renew_task(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            root.path().to_owned(),
        )
    };
    let first = spawn();
    tls::shutdown();
    tokio::time::timeout(Duration::from_secs(1), first)
        .await
        .unwrap()
        .unwrap();
    tls::register_router(Router::new());
    let active = spawn();
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(!active.is_finished());
    tls::register_router(Router::new());
    tokio::time::timeout(Duration::from_secs(1), active)
        .await
        .unwrap()
        .unwrap();
    let next = spawn();
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(!next.is_finished());
    tls::shutdown();
    tokio::time::timeout(Duration::from_secs(1), next)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        crate::storage::load_settings(root.path()).unwrap(),
        settings
    );
    assert!(!tls::runtime_status().0);
}

#[tokio::test]
async fn cancelled_ip_preflight_does_not_save_or_begin_issuance() {
    let _guard = tls::TEST_RUNTIME.lock().await;
    let (dir, state, _, _) = crate::gateway::native_mcp_http::tests::fixture().await;
    let original = crate::storage::load_settings(dir.path()).unwrap();
    let seen = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = seen.clone();
    let app = Router::new().route(
        "/address",
        get(move || {
            let signal = signal.clone();
            async move {
                signal.notify_one();
                std::future::pending::<String>().await
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/address", socket.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(socket, app).await;
    });
    let task = tokio::spawn(async move {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let urls = [url.as_str()];
        tls::until_stopped(apply(
            &state,
            json!({"mode":"ip","ip":""}),
            detect_from(&client, &urls),
        ))
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), seen.notified())
        .await
        .unwrap();
    tls::stop();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    assert_eq!(crate::storage::load_settings(dir.path()).unwrap(), original);
    assert!(!tls::runtime_status().0);
    assert!(!tls::http_listener_active());
}

#[tokio::test]
async fn invalid_https_admin_requests_preserve_the_vault_and_listener_state() {
    let _guard = tls::TEST_RUNTIME.lock().await;
    let (dir, state, _, _) = crate::gateway::native_mcp_http::tests::fixture().await;
    let original = crate::storage::load_settings(dir.path()).unwrap();
    let revision = tls::revision();
    for invalid in [
        json!({"mode":"ip","ip":"192.168.1.5"}),
        json!({"mode":"domain","domain":"not a domain"}),
        json!({"mode":"domain","domain":"*.example.com"}),
        json!({"mode":"custom","certPem":"x","keyPem":"y"}),
        json!({"mode":"bogus"}),
    ] {
        let reply = handle_apply(&state, invalid).await;
        assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
        assert_eq!(crate::storage::load_settings(dir.path()).unwrap(), original);
        assert_eq!(tls::revision(), revision);
    }
}

#[tokio::test]
async fn startup_waits_outside_installation_and_apply_off_takes_one_lock() {
    let _runtime = tls::TEST_RUNTIME.lock().await;
    let (dir, state, _, _) = crate::gateway::native_mcp_http::tests::fixture().await;
    let mut saved = crate::storage::load_settings(dir.path()).unwrap();
    saved["https"] = json!({"mode":"custom","active":true,"port":8443});
    crate::storage::save_settings(dir.path(), saved).unwrap();
    let bytes = axum::body::to_bytes(handle_status(&state).into_body(), 65536).await.unwrap();
    let report: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(report["redirect"], false);
    {
        let _busy = ISSUANCE.lock().await;
        let startup = maintenance(reqwest::Client::new(), dir.path().to_owned());
        tokio::pin!(startup);
        tokio::select! {
            biased;
            _ = &mut startup => panic!("maintenance ended early"),
            _ = tokio::task::yield_now() => {}
        }
        let install = tokio::time::timeout(Duration::from_secs(1), tls::until_stopped(async {}));
        assert_eq!(install.await.unwrap(), Some(()));
        assert_eq!(handle_disable(&state).status(), 409);
    }
    let reply = handle_apply(&state, json!({"mode":"off"})).await;
    assert_eq!(reply.status(), 200);
    let saved = crate::storage::load_settings(dir.path()).unwrap();
    assert_eq!(saved["https"]["mode"], "off");
    assert_eq!(saved["https"]["active"], false);
    assert_eq!(saved["https"]["port"], 8443);
}
