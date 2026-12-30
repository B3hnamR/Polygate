//! Unit and loopback tests for `native_acme`.
async fn free_challenge_port() -> u16 {
    tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

use super::native_acme::*;
use serde_json::json;
use std::fs;
use std::net::Ipv4Addr;

#[test]
fn builds_jws_thumbprint_dns_and_ip_csr_and_journaled_pem_pair() {
    let pkcs8 = generate_p256_pkcs8().unwrap();
    let jwk = p256_jwk(&pkcs8).unwrap();
    assert_eq!(jwk["kty"], "EC");
    assert_eq!(jwk["crv"], "P-256");
    let tp = jwk_thumbprint(&jwk).unwrap();
    assert_eq!(tp.len(), 43);

    let jws = sign_acme_jws(
        &pkcs8,
        "https://acme.example/new-order",
        "nonce-1",
        None,
        Some(&json!({ "identifiers": [{ "type": "dns", "value": "gw.example.com" }] })),
    )
    .unwrap();
    assert!(jws["protected"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(jws["signature"].as_str().is_some_and(|s| !s.is_empty()));

    let csr_dns = build_csr_der(Identifier::Dns("gw.example.com"), &pkcs8).unwrap();
    assert_eq!(csr_dns[0], 0x30);
    let csr_ip = build_csr_der(Identifier::Ip(Ipv4Addr::new(198, 51, 100, 1)), &pkcs8).unwrap();
    assert_eq!(csr_ip[0], 0x30);

    let dir = tempfile::tempdir().unwrap();
    let cert = "-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----";
    let key = "-----BEGIN PRIVATE KEY-----\nBBB\n-----END PRIVATE KEY-----";
    write_pem_pair(dir.path(), "acme", cert, key).unwrap();
    assert_eq!(
        read_pem_pair(dir.path(), "acme"),
        (Some(cert.to_owned()), Some(key.to_owned()))
    );
    assert!(!journal_path(dir.path(), "acme").exists());

    set_http01_challenge("tok_123-abc", "tok_123-abc.thumb").unwrap();
    assert_eq!(
        lookup_http01_challenge("tok_123-abc").as_deref(),
        Some("tok_123-abc.thumb")
    );
    clear_http01_challenge("tok_123-abc");
    assert!(lookup_http01_challenge("tok_123-abc").is_none());

    assert_eq!(
        safe_https_redirect(Some("evil.example"), &["gw.example.com"], 443, "/v1/models"),
        Some("https://gw.example.com/v1/models".to_owned())
    );
}

#[tokio::test]
async fn issues_and_renews_certificate_against_loopback_mock_acme_ca() {
    let _tls = super::native_tls_server::TEST_RUNTIME.lock().await;
    use axum::{
        Router,
        http::HeaderMap,
        response::IntoResponse,
        routing::{get, head, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::net::TcpListener;

    let validated = Arc::new(AtomicBool::new(false));
    let v_authz = validated.clone();
    let v_ch = validated.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let b1 = base.clone();
    let b2 = base.clone();
    let b3 = base.clone();
    let b4 = base.clone();
    let pause = Arc::new(AtomicBool::new(false));
    let pause_cert = pause.clone();
    let reached = Arc::new(tokio::sync::Notify::new());
    let cert_reached = reached.clone();
    let app = Router::new()
        .route(
            "/dir",
            get(move || {
                let b = b1.clone();
                async move {
                    axum::Json(json!({
                        "newNonce": format!("{b}/nonce"),
                        "newAccount": format!("{b}/acct"),
                        "newOrder": format!("{b}/order"),
                    }))
                }
            }),
        )
        .route("/nonce", head(|| async { ([("replay-nonce", "n1")], "") }))
        .route(
            "/acct",
            post(move |_h: HeaderMap| {
                let b = b2.clone();
                async move {
                    (
                        [("location", format!("{b}/acct/1")), ("replay-nonce", "n2".to_owned())],
                        axum::Json(json!({ "status": "valid" })),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/order",
            post(move || {
                let b = b3.clone();
                async move {
                    (
                        [("location", format!("{b}/order/1")), ("replay-nonce", "n3".to_owned())],
                        axum::Json(json!({
                            "status": "pending",
                            "authorizations": [format!("{b}/authz/1")],
                            "finalize": format!("{b}/finalize"),
                        })),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/authz/1",
            post(move || {
                let b = b4.clone();
                let v = v_authz.clone();
                async move {
                    let status = if v.load(Ordering::SeqCst) {
                        "valid"
                    } else {
                        "pending"
                    };
                    (
                        [("replay-nonce", "n4")],
                        axum::Json(json!({
                            "status": status,
                            "challenges": [{ "type": "http-01", "token": "tok_mock", "url": format!("{b}/ch/1") }]
                        })),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/ch/1",
            post(move || {
                let v = v_ch.clone();
                async move {
                    assert!(lookup_http01_challenge("tok_mock").is_some());
                    v.store(true, Ordering::SeqCst);
                    (
                        [("replay-nonce", "n5")],
                        axum::Json(json!({ "status": "valid" })),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/finalize",
            post({
                let b = base.clone();
                move || {
                    let b = b.clone();
                    async move {
                        (
                            [("replay-nonce", "n6")],
                            axum::Json(json!({
                                "status": "valid",
                                "certificate": format!("{b}/cert/1"),
                            })),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/cert/1",
            post(move || {
                let pause=pause_cert.clone();
                let reached=cert_reached.clone();
                async move {
                if pause.load(Ordering::SeqCst){
                    reached.notify_one();
                    std::future::pending::<()>().await;
                }
                (
                    [("replay-nonce", "n7")],
                    "-----BEGIN CERTIFICATE-----\nMOCK\n-----END CERTIFICATE-----\n",
                )
                    .into_response()
                }
            }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let acct_key = generate_p256_pkcs8().unwrap();
    let cert_key = generate_p256_pkcs8().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (cert_pem, key_pem) = issue_certificate(
        &reqwest::Client::new(),
        &format!("{base}/dir"),
        Identifier::Dns("gw.example.com"),
        &acct_key,
        &cert_key,
        dir.path(),
        "acme",
        Some("ops@example.test"),
    )
    .await
    .expect("ACME loopback issuance should succeed");

    assert!(cert_pem.contains("BEGIN CERTIFICATE"));
    assert!(key_pem.contains("BEGIN PRIVATE KEY"));
    let inner = key_pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<String>();
    assert!(
        inner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')),
        "key PEM must use standard base64"
    );
    assert_eq!(
        read_pem_pair(dir.path(), "acme"),
        (Some(cert_pem), Some(key_pem))
    );
    assert!(lookup_http01_challenge("tok_mock").is_none());

    // Verify renew_from_settings end-to-end with vault persistence and account key reuse.
    let vault_dir = tempfile::tempdir().unwrap();
    fs::write(vault_dir.path().join("vault.key"), [0x66u8; 32]).unwrap();
    let seed = json!({
        "enabled": true,
        "providers": [],
        "https": {
            "mode": "acme",
            "domain": "gw.example.com",
            "email": "ops@example.test",
            "httpPort": free_challenge_port().await,
            "directoryUrl": format!("{base}/dir"),
        }
    });
    crate::storage::save_settings(vault_dir.path(), seed).unwrap();

    validated.store(false, Ordering::SeqCst);
    let (st1, body1) = renew_from_settings(&reqwest::Client::new(), vault_dir.path()).await;
    assert_eq!(st1, 200, "{body1}");
    assert_eq!(body1["ok"], true);
    let key_after_1 = fs::read(tls_dir(vault_dir.path()).join("acme-account.der")).unwrap();
    let saved = crate::storage::load_settings(vault_dir.path()).unwrap();
    assert_eq!(saved["https"]["active"], true);
    assert_eq!(saved["https"]["lastError"], "");
    assert!(
        saved["https"]["certPem"]
            .as_str()
            .unwrap_or("")
            .contains("BEGIN CERTIFICATE")
    );

    validated.store(false, Ordering::SeqCst);
    let (st2, body2) = renew_from_settings(&reqwest::Client::new(), vault_dir.path()).await;
    assert_eq!(st2, 200);
    assert_eq!(body2["ok"], true);
    let key_after_2 = fs::read(tls_dir(vault_dir.path()).join("acme-account.der")).unwrap();
    assert_eq!(
        key_after_1, key_after_2,
        "account key must be reused across renewals"
    );
    let snapshot = crate::storage::load_settings(vault_dir.path()).unwrap();
    let pair = read_pem_pair(vault_dir.path(), "acme");
    pause.store(true, Ordering::SeqCst);
    validated.store(false, Ordering::SeqCst);
    let root = vault_dir.path().to_owned();
    let waiting = tokio::spawn(async move {
        renew_from_settings(
            &reqwest::Client::builder().no_proxy().build().unwrap(),
            &root,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
        .await
        .unwrap();
    super::native_tls_server::stop();
    let (status, _) = tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, 409);
    assert_eq!(
        crate::storage::load_settings(vault_dir.path()).unwrap(),
        snapshot
    );
    assert_eq!(read_pem_pair(vault_dir.path(), "acme"), pair);
    assert!(lookup_http01_challenge("tok_mock").is_none());
}

#[tokio::test]
async fn stale_failed_issuance_preserves_new_configuration_and_stop_drops_request() {
    use super::native_tls_server as tls;
    use axum::{Router, routing::get};
    use std::sync::Arc;
    use tokio::{
        sync::Notify,
        time::{Duration, timeout},
    };
    let _guard = tls::TEST_RUNTIME.lock().await;
    for cancel in [false, true] {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let app = Router::new().route(
            "/directory",
            get({
                let entered = reached.clone();
                let finish = release.clone();
                move || {
                    let signal = entered.clone();
                    let gate = finish.clone();
                    async move {
                        signal.notify_one();
                        gate.notified().await;
                        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "failed")
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("vault.key"), [0x76; 32]).unwrap();
        let config = json!({"providers":[],"https":{"mode":"domain","domain":"gw.example.test","httpPort":free_challenge_port().await,"directoryUrl":format!("http://{addr}/directory")}});
        crate::storage::save_settings(root.path(), config.clone()).unwrap();
        let p = root.path().to_owned();
        let job = tokio::spawn(async move {
            renew_from_settings(&reqwest::Client::builder().no_proxy().build().unwrap(), &p).await
        });
        timeout(Duration::from_secs(3), reached.notified())
            .await
            .unwrap();
        let expected = if cancel {
            tls::stop();
            config
        } else {
            let newer = json!({"providers":[],"https":{"mode":"off","httpPort":9090}});
            crate::storage::save_settings(root.path(), newer.clone()).unwrap();
            release.notify_one();
            newer
        };
        let (status, result) = timeout(Duration::from_secs(2), job).await.unwrap().unwrap();
        assert_eq!(status, if cancel { 409 } else { 502 });
        assert_eq!(result["ok"], false);
        release.notify_one();
        tokio::task::yield_now().await;
        assert_eq!(
            crate::storage::load_settings(root.path()).unwrap(),
            expected
        );
        assert!(!pair_present(root.path(), "acme"));
        assert!(!tls::http_listener_active());
    }
}
