//! Unit and loopback TLS tests for `native_tls_server`.
use super::native_tls_server::{build_server_config, runtime_status, start_or_reload, stop};
use axum::routing::get;
use axum::{Json, Router};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::json;

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    out.push(tag);
    if body.len() < 128 {
        out.push(body.len() as u8);
    } else if body.len() < 256 {
        out.push(0x81);
        out.push(body.len() as u8);
    } else {
        out.push(0x82);
        out.push((body.len() >> 8) as u8);
        out.push((body.len() & 0xff) as u8);
    }
    out.extend_from_slice(body);
    out
}

fn der_seq(parts: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = parts.iter().flat_map(|p| p.iter().copied()).collect();
    der(0x30, &body)
}

fn der_oid(arcs: &[u32]) -> Vec<u8> {
    let mut body = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &arc in &arcs[2..] {
        let mut stack = vec![(arc & 0x7f) as u8];
        let mut v = arc >> 7;
        while v > 0 {
            stack.push(((v & 0x7f) | 0x80) as u8);
            v >>= 7;
        }
        stack.reverse();
        body.extend_from_slice(&stack);
    }
    der(0x06, &body)
}

fn pem_wrap(label: &str, data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut raw = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        raw.push(TABLE[((n >> 18) & 63) as usize] as char);
        raw.push(TABLE[((n >> 12) & 63) as usize] as char);
        raw.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        raw.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    let mut body = String::new();
    for (i, ch) in raw.bytes().enumerate() {
        if i > 0 && i % 64 == 0 {
            body.push('\n');
        }
        body.push(ch as char);
    }
    format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
}

/// Builds a minimal self-signed X.509 v3 P-256 certificate + PKCS#8 key PEM pair
/// valid from 2020-01-01 to 2035-01-01 for `localhost` / `127.0.0.1`.
fn generate_self_signed_p256_pem() -> (String, String) {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let kp =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();

    let version = der(0xa0, &der(0x02, &[0x02]));
    let serial = der(0x02, &[0x01]);
    let sig_alg = der_seq(&[der_oid(&[1, 2, 840, 10045, 4, 3, 2])]);
    let cn_attr = der_seq(&[der_oid(&[2, 5, 4, 3]), der(0x0c, b"localhost")]);
    let name = der_seq(&[der(0x31, &cn_attr)]);
    let validity = der_seq(&[der(0x17, b"200101000000Z"), der(0x17, b"350101000000Z")]);

    let spki_alg = der_seq(&[
        der_oid(&[1, 2, 840, 10045, 2, 1]),
        der_oid(&[1, 2, 840, 10045, 3, 1, 7]),
    ]);
    let mut pub_bit = vec![0u8];
    pub_bit.extend_from_slice(kp.public_key().as_ref());
    let spki = der_seq(&[spki_alg, der(0x03, &pub_bit)]);

    let san_entries = der_seq(&[der(0x82, b"localhost"), der(0x87, &[127, 0, 0, 1])]);
    let san_ext = der_seq(&[der_oid(&[2, 5, 29, 17]), der(0x04, &san_entries)]);
    let exts = der(0xa3, &der_seq(&[san_ext]));

    let tbs = der_seq(&[
        version,
        serial,
        sig_alg.clone(),
        name.clone(),
        validity,
        name,
        spki,
        exts,
    ]);
    let sig = kp.sign(&rng, &tbs).unwrap();
    let mut sig_bit = vec![0u8];
    sig_bit.extend_from_slice(sig.as_ref());
    let cert_der = der_seq(&[tbs, sig_alg, der(0x03, &sig_bit)]);

    (
        pem_wrap("CERTIFICATE", &cert_der),
        pem_wrap("PRIVATE KEY", pkcs8.as_ref()),
    )
}

#[test]
fn validates_cert_and_key_pair_and_rejects_mismatch() {
    let (cert_a, key_a) = generate_self_signed_p256_pem();
    let (_, key_b) = generate_self_signed_p256_pem();
    assert!(build_server_config(&cert_a, &key_a).is_ok());
    assert!(build_server_config(&cert_a, &key_b).is_err());
    assert!(build_server_config("not-a-cert", &key_a).is_err());
}

#[tokio::test]
async fn serves_live_https_with_hsts_over_loopback() {
    let _tls = super::native_tls_server::TEST_RUNTIME.lock().await;
    let (cert_pem, key_pem) = generate_self_signed_p256_pem();
    let dir = tempfile::tempdir().unwrap();
    let router = Router::new().route(
        "/health",
        get(
            |_: axum::Extension<super::native_tls_server::TlsConnection>| async {
                Json(json!({ "ok": true }))
            },
        ),
    );
    let settings = json!({
        "https": {
            "mode": "manual",
            "bindHost": "127.0.0.1",
            "port": 0,
            "hsts": true,
            "redirect": false,
            "certPem": cert_pem,
            "keyPem": key_pem,
        }
    });

    super::native_tls_server::register_router(router.clone());
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect = http.local_addr().unwrap().port();
    drop(http);
    let mut settings = settings;
    settings["https"]["redirect"] = json!(true);
    settings["https"]["httpPort"] = json!(redirect);
    settings["https"]["domain"] = json!("localhost");
    let bound = start_or_reload(router.clone(), dir.path(), &settings)
        .await
        .expect("HTTPS listener should bind on loopback");
    assert!(runtime_status().0);

    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = client
        .get(format!("https://127.0.0.1:{}/health", bound.port()))
        .send()
        .await
        .expect("HTTPS GET should succeed");
    assert_eq!(resp.status().as_u16(), 200);
    assert!(
        resp.headers()
            .get("strict-transport-security")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.contains("max-age=31536000"))
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);

    settings["https"]["port"] = json!(bound.port());
    let busy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied = busy.local_addr().unwrap().port();
    let plain = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let url = format!("http://127.0.0.1:{redirect}/catalog");
    for (field, bad) in [
        ("port", json!(occupied)),
        ("port", json!(70000)),
        ("httpPort", json!(occupied)),
        ("keyPem", json!("invalid")),
    ] {
        let mut changed = settings.clone();
        changed["https"][field] = bad;
        assert!(
            start_or_reload(Router::new(), dir.path(), &changed)
                .await
                .is_err()
        );
        assert_eq!(runtime_status().1, Some(bound.to_string()));
        assert!(super::native_tls_server::serves_challenges(redirect));
        let answer = plain
            .get(&url)
            .header("host", "localhost")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 308);
        assert_eq!(
            answer.headers()["location"],
            format!("https://localhost:{}/catalog", bound.port())
        );
        let fresh = reqwest::Client::builder()
            .no_proxy()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        assert_eq!(
            fresh
                .get(format!("https://{bound}/health"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    assert_eq!(
        start_or_reload(router, dir.path(), &settings)
            .await
            .unwrap(),
        bound
    );
    let token = "fixture-challenge-123456";
    super::native_acme::set_http01_challenge(token, "fixture.authorization").unwrap();
    let answer = plain
        .get(format!(
            "http://127.0.0.1:{redirect}/.well-known/acme-challenge/{token}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.text().await.unwrap(), "fixture.authorization");
    super::native_acme::clear_http01_challenge(token);
    exercise_staged_installation(&settings["https"], occupied, bound).await;
    super::native_tls_server::shutdown();
    stop();
    assert!(!runtime_status().0);
    assert!(!super::native_tls_server::serves_challenges(redirect));
}

#[tokio::test]
async fn legacy_pair_journal_wins_over_mixed_files_and_inline_values() {
    use super::native_acme::{journal_path, read_pem_pair, tls_dir};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (cert, key) = generate_self_signed_p256_pem();
    let (other, _) = generate_self_signed_p256_pem();
    std::fs::create_dir_all(tls_dir(root)).unwrap();
    for (alias, store) in [("custom", "manual"), ("domain", "acme")] {
        std::fs::write(tls_dir(root).join(format!("{alias}-fullchain.pem")), &other).unwrap();
        std::fs::write(tls_dir(root).join(format!("{alias}-privkey.pem")), &key).unwrap();
        let journal = journal_path(root, alias);
        std::fs::write(&journal, json!({"cert":cert,"key":key}).to_string()).unwrap();
        for _ in 0..2 {
            assert_eq!(
                read_pem_pair(root, store),
                (Some(cert.clone()), Some(key.clone()))
            );
        }
        let settings = json!({"https":{"mode":store,"port":0,"bindHost":"127.0.0.1","certPem":cert,"keyPem":key}});
        for invalid in [r#"{"cert":null,"key":null}"#, "{"] {
            std::fs::write(&journal, invalid).unwrap();
            assert_eq!(read_pem_pair(root, store), (None, None));
            assert!(
                start_or_reload(Router::new(), root, &settings)
                    .await
                    .is_err()
            );
        }
    }
}

async fn exercise_staged_installation(
    initial: &serde_json::Value,
    busy: u16,
    bound: std::net::SocketAddr,
) {
    use super::{native_acme as acme, native_tls_server as tls};
    use crate::storage::{load_settings, save_settings};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("vault.key"), [0x76; 32]).unwrap();
    save_settings(root, json!({"providers":[]})).unwrap();
    let mut candidate = initial.clone();
    candidate["port"] = json!(busy);
    assert!(
        tls::install(root, None, &candidate, tls::revision())
            .await
            .is_err()
    );
    assert!(!acme::pair_present(root, "manual"));
    assert!(load_settings(root).unwrap().get("https").is_none());
    tls::install(root, None, initial, tls::revision())
        .await
        .unwrap();
    let pair = acme::read_pem_pair(root, "manual");
    assert_eq!(pair.0.as_deref(), initial["certPem"].as_str());
    assert_eq!(pair.1.as_deref(), initial["keyPem"].as_str());
    let (cert, key) = generate_self_signed_p256_pem();
    candidate["certPem"] = json!(cert);
    candidate["keyPem"] = json!(key);
    for mode in ["manual", "acme", "ip"] {
        candidate["mode"] = json!(mode);
        let err = tls::install(root, Some(initial), &candidate, tls::revision())
            .await
            .unwrap_err();
        assert!(err.contains("Cannot bind"), "{err}");
        assert_eq!(acme::read_pem_pair(root, "manual"), pair);
        assert!(!acme::pair_present(root, "ip"));
        assert!(!acme::pair_present(root, "acme"));
        assert_eq!(load_settings(root).unwrap()["https"], *initial);
        assert_eq!(runtime_status().1, Some(bound.to_string()));
    }
    candidate["port"] = json!(bound.port());
    assert!(
        tls::install(root, None, &candidate, tls::revision())
            .await
            .is_err()
    );
    assert!(!acme::pair_present(root, "ip"));
    let old = tls::revision();
    stop();
    assert!(
        tls::install(root, Some(initial), &candidate, old)
            .await
            .is_err()
    );
    assert!(!runtime_status().0);
    assert_eq!(load_settings(root).unwrap()["https"], *initial);
}

#[tokio::test]
async fn disable_serializes_changes_and_retains_live_tls_when_vault_is_unavailable() {
    use super::{native_https_ops as ops, native_tls_server as tls};
    use crate::storage::{load_settings, save_settings};
    let _lock = tls::TEST_RUNTIME.lock().await;
    let (dir, state, _, _) = super::native_mcp_http::tests::fixture().await;
    let (cert, key) = generate_self_signed_p256_pem();
    let settings = json!({"providers":[],"https":{"mode":"manual","bindHost":"127.0.0.1","port":0,"certPem":cert,"keyPem":key,"redirect":false}});
    save_settings(dir.path(), settings.clone()).unwrap();
    let router = Router::new().route("/health", get(|| async { "ok" }));
    let bound = start_or_reload(router, dir.path(), &settings)
        .await
        .unwrap();
    let revision = tls::revision();
    {
        let _busy = ops::ISSUANCE.lock().await;
        assert_eq!(ops::handle_disable(&state).status(), 409);
    }
    let missing = tempfile::tempdir().unwrap();
    let mut broken = state.clone();
    broken.backend.state_dir = missing.path().to_owned();
    assert_eq!(ops::handle_disable(&broken).status(), 400);
    assert_eq!(tls::revision(), revision);
    assert_eq!(load_settings(dir.path()).unwrap(), settings);
    let response = reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap()
        .get(format!("https://{bound}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().await.unwrap(), "ok");
    assert_eq!(ops::handle_disable(&state).status(), 200);
    assert_eq!(load_settings(dir.path()).unwrap()["https"]["mode"], "off");
    assert!(!runtime_status().0);
    assert!(!tls::http_listener_active());
    assert!(
        tls::install(
            dir.path(),
            Some(&settings["https"]),
            &settings["https"],
            revision
        )
        .await
        .is_err()
    );
    assert_eq!(load_settings(dir.path()).unwrap()["https"]["mode"], "off");
}

#[tokio::test]
async fn registered_tls_requires_complete_readable_pair_and_survives_managed_rebind_failure() {
    use super::{native_acme as acme, native_tls_server as tls};
    use crate::storage::{load_settings, save_settings};
    let _lock = tls::TEST_RUNTIME.lock().await;
    tls::register_router(Router::new());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [0x76; 32]).unwrap();
    let (cert, key) = generate_self_signed_p256_pem();
    let mut settings = json!({"providers":[],"https":{"mode":"custom","port":0,"bindHost":"127.0.0.1","redirect":false}});
    save_settings(root, settings.clone()).unwrap();
    let tls_dir = acme::tls_dir(root);
    std::fs::create_dir_all(&tls_dir).unwrap();
    let chain = tls_dir.join("custom-fullchain.pem");
    let secret = tls_dir.join("custom-privkey.pem");
    for i in 0..3 {
        if i == 1 {
            std::fs::write(&chain, &cert).unwrap();
        }
        if i == 2 {
            std::fs::write(&secret, &key).unwrap();
            std::fs::write(&chain, &cert[..120]).unwrap();
        }
        assert!(tls::reload_registered(root).await.is_err());
        assert!(!runtime_status().0);
        assert!(!tls::http_listener_active());
    }
    std::fs::write(&chain, &cert).unwrap();
    assert!(tls::reload_registered(root).await.unwrap().is_some());
    settings["https"]["mode"] = json!("off");
    save_settings(root, settings.clone()).unwrap();
    assert!(tls::reload_registered(root).await.unwrap().is_none());
    assert!(!runtime_status().0);
    let busy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (fresh, private) = generate_self_signed_p256_pem();
    let candidate = json!({"mode":"ip","bindHost":"127.0.0.1","port":busy.local_addr().unwrap().port(),"certPem":fresh,"keyPem":private});
    assert!(
        tls::install(root, Some(&settings["https"]), &candidate, tls::revision())
            .await
            .is_err()
    );
    assert!(!runtime_status().0);
    assert!(!tls::http_listener_active());
    assert!(!acme::pair_present(root, "ip"));
    settings["https"]["mode"] = json!("ip");
    acme::write_pem_pair(root, "ip", &cert, &key).unwrap();
    save_settings(root, settings.clone()).unwrap();
    let bound = tls::reload_registered(root).await.unwrap().unwrap();
    let old_pair = acme::read_pem_pair(root, "ip");
    assert!(
        tls::install(root, Some(&settings["https"]), &candidate, tls::revision())
            .await
            .unwrap_err()
            .contains("Cannot bind")
    );
    assert!(runtime_status().2.contains("Cannot bind"));
    let empty = tempfile::tempdir().unwrap();
    assert!(tls::reload_registered(empty.path()).await.is_err());
    assert_eq!(runtime_status().1, Some(bound.to_string()));
    assert_eq!(load_settings(root).unwrap(), settings);
    assert_eq!(acme::read_pem_pair(root, "ip"), old_pair);
    tls::register_router(Router::new());
    assert!(!runtime_status().0);
    drop(busy);
    tls::install(root, Some(&settings["https"]), &candidate, tls::revision())
        .await
        .unwrap();
    assert!(runtime_status().0);
    assert!(runtime_status().2.is_empty());
    assert_eq!(
        acme::read_pem_pair(root, "ip").0.as_deref(),
        candidate["certPem"].as_str()
    );
    tls::shutdown();
}

#[tokio::test]
async fn failed_challenge_bind_and_issuance_keep_actual_redirect_and_saved_port() {
    use super::{native_acme as acme, native_tls_server as tls};
    use crate::storage::{load_settings, save_settings};
    use tokio::net::TcpListener;
    let _guard = tls::TEST_RUNTIME.lock().await;
    tls::register_router(Router::new());
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(dir.join("vault.key"), [0x61; 32]).unwrap();
    let (cert, key) = generate_self_signed_p256_pem();
    let reserve = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect = reserve.local_addr().unwrap().port();
    drop(reserve);
    let live = json!({"https":{"mode":"custom","port":0,"bindHost":"127.0.0.1","redirect":true,
       "domain":"localhost","httpPort":redirect,"certPem":cert,"keyPem":key}});
    let bound = start_or_reload(Router::new(), dir, &live).await.unwrap();
    let saved = json!({"providers":[],"https":{"mode":"off","httpPort":0}});
    save_settings(dir, saved.clone()).unwrap();
    let ca = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ca.local_addr().unwrap();
    let app = Router::new().route(
        "/directory",
        get(|| async { axum::http::StatusCode::BAD_GATEWAY }),
    );
    let server = tokio::spawn(async move { axum::serve(ca, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let busy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = busy.local_addr().unwrap().port();
    let mut blocker = Some(busy);
    for bind_failure in [true, false] {
        if !bind_failure {
            drop(blocker.take());
        }
        let candidate = json!({"mode":"domain","domain":"gw.example.test","httpPort":port,"directoryUrl":format!("http://{addr}/directory")});
        let (status, result) = acme::renew_candidate(
            &client,
            dir,
            Some(&saved["https"]),
            candidate,
            tls::revision(),
        )
        .await;
        assert_eq!(status, 502, "{result}");
        assert_eq!(
            result["error"]
                .as_str()
                .unwrap()
                .contains("Could not listen"),
            bind_failure,
            "{result}"
        );
        assert_eq!(load_settings(dir).unwrap(), saved);
        assert_eq!(runtime_status().1, Some(bound.to_string()));
        assert!(tls::serves_challenges(redirect));
        let res = client
            .get(format!("http://127.0.0.1:{redirect}/catalog"))
            .header("host", "localhost")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 308);
        assert_eq!(
            res.headers()["location"],
            format!("https://localhost:{}/catalog", bound.port())
        );
    }
    let _released = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    server.abort();
    tls::shutdown();
}

#[tokio::test]
async fn stopped_install_ignores_late_bind_success_and_failure() {
    use super::{native_acme as acme, native_tls_server as tls};
    use crate::storage::{load_settings, save_settings};
    let _guard = tls::TEST_RUNTIME.lock().await;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(dir.join("vault.key"), [0x61; 32]).unwrap();
    let saved = json!({"providers":[],"https":{"mode":"off"}});
    save_settings(dir, saved.clone()).unwrap();
    let (cert, key) = generate_self_signed_p256_pem();
    let busy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    for port in [0, busy.local_addr().unwrap().port()] {
        tls::register_router(Router::new());
        let candidate = json!({"mode":"ip","bindHost":"127.0.0.1","redirect":false,"port":port,"certPem":cert,"keyPem":key});
        let before = tls::revision();
        let status = runtime_status();
        let err = tls::BEFORE_BIND
            .scope(
                stop,
                tls::install(dir, Some(&saved["https"]), &candidate, before),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains(if port == 0 {
                "changed during reload"
            } else {
                "Cannot bind"
            }),
            "{err}"
        );
        assert_ne!(before, tls::revision());
        assert_eq!(runtime_status(), status);
        assert!(!tls::http_listener_active());
        assert_eq!(load_settings(dir).unwrap(), saved);
        assert!(!acme::pair_present(dir, "ip"));
    }
    tls::shutdown();
}

#[tokio::test]
async fn dashboard_custom_tls_roundtrip_sets_secure_sessions_and_restores_http() {
    use super::{native_protocol_tests::fixture, native_server, native_tls_server as tls};
    use serde_json::Value;
    let _guard = tls::TEST_RUNTIME.lock().await;
    let f = fixture().await;
    tls::register_router(native_server::router(f.state.clone()));
    let (cert, key) = generate_self_signed_p256_pem();
    let port = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let apply = |body: Value| {
        f.client
            .post(format!("{}/admin/https/apply", f.base))
            .bearer_auth("synthetic")
            .json(&body)
            .send()
    };
    let mut config = json!({"mode":"custom","certPem":cert,"keyPem":"invalid","domain":"localhost","bindHost":"127.0.0.1","redirect":false,"hsts":true,"port":port});
    assert_eq!(apply(config.clone()).await.unwrap().status(), 400);
    config["keyPem"] = json!(key);
    assert_eq!(apply(config).await.unwrap().status(), 200);
    let secure = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .no_proxy()
        .http1_only()
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{port}");
    for path in ["/healthz", "/admin/state", "/admin/https"] {
        let reply = secure
            .get(format!("{base}{path}"))
            .bearer_auth("synthetic")
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{path}");
        if path == "/admin/https" {
            let doc = reply.json::<Value>().await.unwrap();
            assert_eq!(doc["active"], true);
            assert_eq!(doc["mode"], "custom");
            assert_eq!(doc["job"]["running"], false);
            assert_eq!(doc["job"]["error"], "");
            assert!(doc["url"].as_str().unwrap().contains(&format!(":{port}")));
        }
    }
    for path in ["/admin/session", "/admin/logout"] {
        let reply = secure
            .post(format!("{base}{path}"))
            .bearer_auth("synthetic")
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{path}");
        assert!(
            reply.headers()["set-cookie"]
                .to_str()
                .unwrap()
                .contains("; Secure")
        );
        assert!(
            reply.headers()["strict-transport-security"]
                .to_str()
                .unwrap()
                .contains("max-age=")
        );
    }
    let off = secure
        .post(format!("{base}/admin/https/disable"))
        .bearer_auth("synthetic")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(off["mode"], "off");
    assert!(!runtime_status().0);
    assert_eq!(
        f.client
            .get(format!("{}/healthz", f.base))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let plain = f
        .client
        .post(format!("{}/admin/session", f.base))
        .header("x-forwarded-proto", "https")
        .bearer_auth("synthetic")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(
        !plain.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .contains("; Secure")
    );
    tls::shutdown();
}

#[tokio::test]
async fn missing_certificate_and_failed_disable_leave_only_loopback_recovery() {
    use super::{native_https_ops as ops, native_tls_server as tls};
    use crate::storage::{load_settings, save_settings};
    let _lock = tls::TEST_RUNTIME.lock().await;
    let f = super::native_protocol_tests::fixture().await;
    let root = &f.state_dir;
    let mut settings = load_settings(root).unwrap();
    settings["https"] = json!({"mode":"custom","domain":"missing.example.test","bindHost":"0.0.0.0","port":0,"httpPort":80,"redirect":true});
    save_settings(root,settings.clone()).unwrap();
    tls::register_router(super::native_server::router(f.state.clone()));
    assert!(tls::reload_registered(root).await.is_err());
    let revision = tls::revision();
    let key = root.join("vault.key");
    let hidden = root.join("unavailable.key");
    std::fs::rename(&key,&hidden).unwrap();
    let status = ops::handle_disable(&f.state).status();
    std::fs::rename(&hidden,&key).unwrap();
    assert_eq!(status,400);
    assert_eq!(tls::revision(),revision);
    assert_eq!(load_settings(root).unwrap()["https"],settings["https"]);
    assert!(!runtime_status().0);
    assert!(!tls::http_listener_active());
    assert!(super::ADDRESS.parse::<std::net::SocketAddr>().unwrap().ip().is_loopback());
    assert!(f.base.starts_with("http://127.0.0.1:"));
    let health = f.client.get(format!("{}/healthz",f.base)).send().await.unwrap();
    assert_eq!(health.status(),200);
    tls::shutdown();
}
