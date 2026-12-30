use super::super::proxy_pool::{ProxyPool, validate_proxy_url};
use super::*;

#[test]
fn malformed_percent_credentials_fail_before_connect() {
    for login in ["bad%:pass", "user:bad%ZZ", "bad%E0%A4:pass"] {
        for scheme in ["http", "socks4a", "socks5"] {
            let raw = format!("{scheme}://{login}@127.0.0.1:8080");
            assert_eq!(validate_proxy_url(&raw), Err("invalid_credentials"));
            assert!(parse_socks_url(&raw).is_none());
        }
    }
    let parsed = parse_socks_url("socks5://u:p%2540@localhost:1080").unwrap();
    assert_eq!(parsed.password.as_deref(), Some("p%40"));
}

#[test]
fn restored_pool_distinguishes_local_and_remote_dns() {
    let pool = ProxyPool::default();
    for scheme in ["http", "socks4", "socks4a", "socks5"] {
        pool.add(scheme, format!("{scheme}://8.8.8.8:1080"))
            .unwrap();
    }
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("pool.json");
    pool.save_to_file(&file).unwrap();
    let restored = ProxyPool::default();
    assert_eq!(restored.load_from_file(&file), 4);
    for item in restored.list() {
        assert_eq!(item.url, format!("{}://8.8.8.8:1080", item.id));
    }
    let items = super::super::native_proxy_parser::parse_proxy_text(
        "socks4a://u:p@8.8.8.8:1080\nsocks4://8.8.8.8:1080",
        "all",
        false,
    )
    .0;
    assert_eq!(items.len(), 2);
    for item in items {
        let parsed = parse_socks_url(&item.proxy).unwrap();
        assert_eq!(parsed.version, 4);
        assert_eq!(parsed.remote_dns, item.proto == "socks4a");
        if parsed.remote_dns {
            assert_eq!(parsed.username.as_deref(), Some("u"));
            assert_eq!(parsed.password.as_deref(), Some("p"));
        }
    }
}

#[tokio::test]
async fn socks4a_domain_and_literal_have_distinct_wire_forms() {
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listen.local_addr().unwrap();
    let remote = parse_socks_url(&format!("socks4a://user@{addr}")).unwrap();
    let local = parse_socks_url(&format!("socks4://user@{addr}")).unwrap();
    assert_ne!(key_of(&remote), key_of(&local));
    let wait = Duration::from_secs(3);
    for (up, host, port, expected) in [
        (
            &remote,
            "service.invalid",
            443,
            &b"\x04\x01\x01\xbb\0\0\0\x01user\0service.invalid\0"[..],
        ),
        (
            &local,
            "localhost",
            80,
            &b"\x04\x01\0P\x7f\0\0\x01user\0"[..],
        ),
        (
            &remote,
            "203.0.113.8",
            80,
            &b"\x04\x01\0P\xcb\0\x71\x08user\0"[..],
        ),
    ] {
        let serve = async {
            let (mut client, _) = listen.accept().await.unwrap();
            let mut raw = vec![0; expected.len()];
            client.read_exact(&mut raw).await.unwrap();
            assert_eq!(raw, expected);
            client.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).await.unwrap();
        };
        let request = async { tokio::join!(serve, socks_connect(up, host, port, wait)) };
        tokio::time::timeout(wait, request)
            .await
            .unwrap()
            .1
            .unwrap();
    }
    for host in [
        "bad\0host",
        "::1",
        "[::1]",
        "",
        "bad host",
        "bad/host",
        &"a".repeat(254),
        "999.1.1.1",
        "0.0.0.1",
    ] {
        assert!(socks_connect(&remote, host, 443, wait).await.is_err());
    }
    assert!(
        socks_connect(&remote, "service.invalid", 0, wait)
            .await
            .is_err()
    );
    let mut bad = remote.clone();
    bad.username = Some("bad\0user".to_owned());
    assert!(
        socks_connect(&bad, "service.invalid", 443, wait)
            .await
            .is_err()
    );
    assert!(futures_util::FutureExt::now_or_never(listen.accept()).is_none());
}

#[tokio::test]
async fn socks5_ipv4_mapped_ipv6_retains_all_sixteen_octets() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = parse_socks_url(&format!("socks5://{}", listener.local_addr().unwrap())).unwrap();
    let wait = Duration::from_secs(3);
    let serve = async {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut greeting = [0; 3];
        client.read_exact(&mut greeting).await.unwrap();
        assert_eq!(greeting, [5, 1, 0]);
        client.write_all(&[5, 0]).await.unwrap();
        let mut raw = [0; 22];
        client.read_exact(&mut raw).await.unwrap();
        assert_eq!(&raw[..4], &[5, 1, 0, 4]);
        assert_eq!(
            &raw[4..20],
            &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 192, 0, 2, 1]
        );
        assert_eq!(&raw[20..], &[1, 187]);
        client
            .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    };
    let pair = async { tokio::join!(serve, socks_connect(&up, "::ffff:192.0.2.1", 443, wait)) };
    tokio::time::timeout(wait, pair).await.unwrap().1.unwrap();
}

#[test]
fn socks_scheme_and_credentials_define_version_and_dns_mode() {
    let plain = parse_socks_url("socks4://1.2.3.4:1081").unwrap();
    assert_eq!(
        (
            plain.version,
            plain.host.as_str(),
            plain.port,
            plain.remote_dns
        ),
        (4, "1.2.3.4", 1081, false)
    );
    let remote = parse_socks_url("socks4a://u@1.2.3.4").unwrap();
    assert_eq!(
        (
            remote.version,
            remote.port,
            remote.username.as_deref(),
            remote.remote_dns
        ),
        (4, 1080, Some("u"), true)
    );
    let auth = parse_socks_url("socks5h://u:p@1.2.3.4:1").unwrap();
    assert_eq!(
        (
            auth.version,
            auth.username.as_deref(),
            auth.password.as_deref()
        ),
        (5, Some("u"), Some("p"))
    );
    assert!(parse_socks_url("http://1.2.3.4:80").is_none());
}

#[tokio::test]
async fn authenticated_socks_preserves_remote_domain_and_returns_bad_gateway_on_refusal() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for password in ["p", "wrong", "wrong", "p"] {
                let (mut peer, _) = listener.accept().await.unwrap();
                let mut hello = [0; 4];
                peer.read_exact(&mut hello).await.unwrap();
                assert_eq!(hello, [5, 2, 0, 2]);
                peer.write_all(&[5, 2]).await.unwrap();
                let mut auth = vec![0; 4 + password.len()];
                peer.read_exact(&mut auth).await.unwrap();
                assert_eq!(&auth[..4], &[1, 1, b'u', password.len() as u8]);
                assert_eq!(&auth[4..], password.as_bytes());
                peer.write_all(&[1, u8::from(password != "p")])
                    .await
                    .unwrap();
                if password != "p" {
                    continue;
                }
                let mut request = [0; 20];
                peer.read_exact(&mut request).await.unwrap();
                assert_eq!(&request, b"\x05\x01\x00\x03\x0dupstream.test\x00\x50");
                peer.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
                    .await
                    .unwrap();
            }
        });
        let url = |pass: &str| format!("socks5://u:{pass}@{addr}");
        for password in ["p", "wrong"] {
            let up = parse_socks_url(&url(password)).unwrap();
            let reply = socks_connect(&up, "upstream.test", 80, Duration::from_secs(2)).await;
            if password == "p" {
                drop(reply.unwrap())
            } else {
                assert!(reply.unwrap_err().contains("rejected"));
            }
        }
        for (password, code) in [("wrong", "502"), ("p", "200")] {
            let bridge = bridge_socks_url(&url(password));
            let port = url::Url::parse(&bridge).unwrap().port().unwrap();
            let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            socket
                .write_all(b"CONNECT upstream.test:80 HTTP/1.1\r\nHost: upstream.test:80\r\n\r\n")
                .await
                .unwrap();
            let mut status = [0; 12];
            socket.read_exact(&mut status).await.unwrap();
            assert_eq!(status.as_slice(), format!("HTTP/1.1 {code}").as_bytes());
        }
        server.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn socks_registry_caps_busy_listeners_and_keeps_accepted_connections() {
    let registry = Mutex::new(HashMap::new());
    let open = |i| bridge_with_registry(&format!("socks5://192.0.2.1:{}", 20000 + i), &registry);
    let first = open(0);
    let address = first.strip_prefix("http://").unwrap();
    let mut client = TcpStream::connect(address).await.unwrap();
    let active = registry
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .active
        .clone();
    tokio::time::timeout(Duration::from_secs(3), async {
        while active.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    for i in 1..64 {
        assert!(open(i).starts_with("http://127.0.0.1:"));
    }
    {
        let map = registry.lock().unwrap();
        assert_eq!(map.len(), MAX_BRIDGES);
        for entry in map.values() {
            entry.active.store(1, Ordering::Release);
            entry
                .last_ms
                .store(if entry.url == first { 0 } else { 1 }, Ordering::Release);
        }
    }
    for i in 64..80 {
        assert!(open(i).starts_with("http://127.0.0.1:"));
        assert_eq!(registry.lock().unwrap().len(), MAX_BRIDGES);
    }
    assert!(registry.lock().unwrap().values().all(|e| e.url != first));
    registry.lock().unwrap().clear();
    assert!(registry.lock().unwrap().is_empty());
    client.write_all(b"invalid\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(3), client.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(answer.contains("400 Bad Request"));
}

#[tokio::test]
async fn socks_cache_hits_extend_idle_age_and_dead_listeners_are_never_reused() {
    let registry = Mutex::new(HashMap::new());
    let raw = "socks5://127.0.0.1:1080";
    let bind = || std::net::TcpListener::bind("127.0.0.1:0");
    let failed = || Err(std::io::Error::from(std::io::ErrorKind::AddrInUse));
    let first = open_bridge(raw, &registry, 0, bind);
    assert!(first.starts_with("http://127.0.0.1:"));
    assert_eq!(open_bridge(raw, &registry, 100, failed), first);
    assert_eq!(open_bridge(raw, &registry, IDLE_MS + 50, failed), first);
    assert_eq!(open_bridge(raw, &registry, IDLE_MS * 2 + 51, failed), raw);
    assert!(registry.lock().unwrap().is_empty());
    assert_ne!(open_bridge(raw, &registry, IDLE_MS * 3, bind), raw);
    let task = registry
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .listener
        .abort_handle();
    task.abort();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(open_bridge(raw, &registry, IDLE_MS * 3 + 1, failed), raw);
    assert!(registry.lock().unwrap().is_empty());
    let next = open_bridge(raw, &registry, IDLE_MS * 3 + 2, bind);
    let client = TcpStream::connect(next.strip_prefix("http://").unwrap())
        .await
        .unwrap();
    drop(client);
}
