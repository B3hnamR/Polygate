use super::*;
use crate::gateway::native_tls_server as tls;

#[tokio::test]
async fn gateway_stop_and_restart_cancel_pending_startup_and_renewal_timers() {
    let _guard = tls::TEST_RUNTIME.lock().await;
    assert_eq!(FIRST_CHECK.as_secs(), 30);
    assert_eq!(CHECK_INTERVAL.as_secs(), 21600);
    for (mode, days, due) in [
        ("off", 0, false),
        ("custom", 1, false),
        ("domain", 31, false),
        ("acme", 30, true),
        ("ip", 1, true),
    ] {
        assert_eq!(
            renewal_due(
                &json!({"https":{"mode":mode,"expiresAt":100+days*DAY_MS}}),
                100
            ),
            due
        );
    }
    let root = tempfile::tempdir().unwrap();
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
