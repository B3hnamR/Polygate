use super::*;
use serde_json::json;

fn urls(raw: &str, hint: &str) -> Vec<String> {
    parse_proxy_text(raw, hint, false)
        .0
        .into_iter()
        .map(|r| r.proxy)
        .collect()
}

#[test]
fn explicit_tls_is_never_reinterpreted_as_plaintext() {
    for raw in [
        "https://alice:secret@8.8.4.4:443",
        "HTTPS://8.8.4.4:443",
        "https://alice:secret@proxy.example:443",
        "https://[2606:4700::1111]:443",
        &format!("https://{}:secret@8.8.4.4:443", "a".repeat(100)),
        "<td>https://alice:secret@8.8.4.4:443</td>",
        "<td>https://alice:secret@8.8.4.4</td><td>443</td>",
        "https://alice:secret@proxy.example",
        r#"{"proxy":"https://alice:secret@8.8.4.4:443","ip":"8.8.4.4","port":443,"protocol":"https"}"#,
        r#"{"proxy":"https:\/\/alice:secret@8.8.4.4:443"}"#,
    ] {
        let (found, warn) = parse_proxy_text(raw, "https", false);
        assert!(found.is_empty(), "{raw}");
        let msg = warn.unwrap();
        assert!(msg.contains("TLS-to-proxy") && !msg.contains("secret") && !msg.contains("alice"));
    }
    assert_eq!(
        urls("https://alice:secret@8.8.4.4:443\n9.9.9.9:80", "https"),
        ["http://9.9.9.9:80"]
    );
    assert_eq!(
        urls(r#"{"ip":"9.9.9.9","port":80,"protocol":"https"}"#, "all"),
        ["http://9.9.9.9:80"]
    );
    assert_eq!(
        urls(
            r#"{"ip":"9.9.9.9","port":80,"protocol":"http","username":"user","password":"https://literal-password"}"#,
            "http"
        ),
        ["http://user:https%3A%2F%2Fliteral-password@9.9.9.9:80"]
    );
    for input in [
        "https://u:p@[2606:4700::1111]:443",
        "https://u:p@proxy.example",
    ] {
        assert!(split_links(input).0.is_empty());
    }
    assert_eq!(
        split_links("https://lists.example:443/list.txt").0,
        ["https://lists.example:443/list.txt"]
    );
}
#[test]
fn reject_tls_record_and_descendants_without_dropping_siblings() {
    for row in [
        r#"{"proxy":"https:\u002f\u002falice:secret@8.8.4.4:443"}"#,
        r#"{"proxy":"https:\/\/alice:secret@8.8.4.4:443"}"#,
        r#"{"proxy":"https://alice:secret@8.8.4.4:443\nhttp://8.8.4.4:443"}"#,
        r#"{"proxy":"https://alice:secret@8.8.4.4:443","address":"8.8.4.4:443:alice:secret"}"#,
        r#"{"proxy":"https://alice:secret@8.8.4.4:443","endpoint":{"ip":"8.8.4.4","port":443,"username":"alice","password":"secret"}}"#,
        r#"{"url":"https://[2606:4700::1111]:443","endpoint":[{"address":"8.8.4.4:443:alice:secret"}]}"#,
    ] {
        let (found, warn) = parse_proxy_text(row, "https", false);
        assert!(found.is_empty());
        assert_eq!(warn.as_deref(), Some(TLS_PROXY_UNSUPPORTED));
        let root = json!({"data":[serde_json::from_str::<Value>(row).unwrap(),{"ip":"9.9.9.9","port":80,"protocol":"https"},{"proxy":"socks4a://1.1.1.1:1080"}]});
        assert_eq!(
            urls(&root.to_string(), "https"),
            ["http://9.9.9.9:80", "socks4a://1.1.1.1:1080"]
        );
    }
    let raw = "https://literal:8@8.8.4.4:443,;|%40\nraw";
    let x =
        json!({"ip":"9.9.9.9","port":80,"protocol":"http","username":"raw%40user","password":raw});
    let found = urls(&x.to_string(), "http");
    assert_eq!(found.len(), 1);
    let parsed = Url::parse(&found[0]).unwrap();
    assert_eq!(decode_once(parsed.username()), "raw%40user");
    assert_eq!(decode_once(parsed.password().unwrap()), raw);
    assert_eq!(
        urls(
            r#"["https://alice:secret@8.8.4.4:443","http://[2606:4700::1111]:80"]"#,
            "https"
        ),
        ["http://[2606:4700::1111]:80"]
    );
    assert_eq!(
        urls(
            r#"["http:\/\/9.9.9.9:80\nsocks4a:\/\/1.1.1.1:1080"]"#,
            "http"
        ),
        ["http://9.9.9.9:80", "socks4a://1.1.1.1:1080"]
    );
}
#[test]
fn arbitrary_metadata_is_scanned_but_credential_fields_are_never_sources() {
    for field in ["endpoint", "value", "metadata", "arbitraryField"] {
        assert_eq!(
            urls(&json!({field:"US proxy 9.9.9.9:80"}).to_string(), "http"),
            ["http://9.9.9.9:80"]
        );
        let doc = json!([{field:"https://alice:secret@8.8.4.4:443","address":"8.8.4.4:443:alice:secret","nested":{"ip":"8.8.4.4","port":443}},{"value":"http://9.9.9.9:80"}]);
        let (items, warn) = parse_proxy_text(&doc.to_string(), "http", false);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].proxy, "http://9.9.9.9:80");
        assert_eq!(warn.as_deref(), Some(TLS_PROXY_UNSUPPORTED));
    }
    for field in [
        "username",
        "user",
        "login",
        "password",
        "pass",
        "pwd",
        "auth",
        "authorization",
        "Proxy-Authorization",
        "token",
        "access_token",
        "refreshToken",
        "api_key",
        "secret",
        "credentials",
    ] {
        for value in [
            json!("http://8.8.4.4:443"),
            json!("https://alice:secret@8.8.4.4:443"),
            json!({"value":"http://8.8.4.4:443"}),
        ] {
            let doc = json!({"endpoint":"http://9.9.9.9:80",field:value});
            let (items, warn) = parse_proxy_text(&doc.to_string(), "http", false);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].proxy, "http://9.9.9.9:80");
            assert!(warn.is_none());
        }
    }
}
#[test]
fn credentials_round_trip_once_without_changing_the_host() {
    for proto in ["http", "socks5"] {
        for d in ["#", "?", "/", "@", "%40", "%", ":", "\\"] {
            let user = format!("127.0.0.1{d}name");
            let password = format!("80{d}secret");
            let doc = json!({"data":[{"ip":"8.8.8.8","port":8080,"protocol":proto,"username":user,"password":password}]});
            let (items, _) = parse_proxy_text(&doc.to_string(), "http", true);
            assert_eq!(items.len(), 1);
            let u = Url::parse(&items[0].proxy).unwrap();
            assert_eq!(u.host_str(), Some("8.8.8.8"));
            assert_eq!(u.port(), Some(8080));
            assert!(u.query().is_none() && u.fragment().is_none());
            assert_eq!(decode_once(u.username()), user);
            assert_eq!(decode_once(u.password().unwrap()), password);
            assert_eq!(
                urls(&items[0].proxy, "http"),
                std::slice::from_ref(&items[0].proxy)
            );
        }
    }
    for (encoded, plain) in [
        ("secret", "secret"),
        ("p%40ss", "p@ss"),
        ("p%2540ss", "p%40ss"),
    ] {
        let proxy = format!("http://user:{encoded}@8.8.8.8:8080");
        assert_eq!(urls(&proxy, "http"), std::slice::from_ref(&proxy));
        assert_eq!(
            decode_once(Url::parse(&proxy).unwrap().password().unwrap()),
            plain
        );
    }
    assert_eq!(
        urls("8.8.8.8:8080:alice:secret", "http"),
        ["http://alice:secret@8.8.8.8:8080"]
    );
}

#[test]
fn downloads_allow_only_canonical_public_ips() {
    for host in [
        "127.0.0.01",
        "010.0.0.1",
        "192.168.001.1",
        "008.8.8.8",
        "256.1.1.1",
        "10.0.0.1",
        "172.16.0.1",
        "169.254.1.1",
        "100.64.0.1",
    ] {
        assert!(!is_public_host(host));
        for raw in [
            format!("{host}:8080"),
            format!("{host}/30:8080"),
            json!({"ip":host,"port":8080}).to_string(),
        ] {
            assert!(parse_proxy_text(&raw, "http", true).0.is_empty(), "{raw}");
        }
    }
    let input = "8.8.4.4:3128\nproxy.example.com:8080\nsocks5://evil.example.net:1080\n[2606:4700::1111]:3128";
    for (downloaded, expected) in [
        (true, vec!["8.8.4.4", "[2606:4700::1111]"]),
        (
            false,
            vec![
                "8.8.4.4",
                "[2606:4700::1111]",
                "evil.example.net",
                "proxy.example.com",
            ],
        ),
    ] {
        let mut hosts = parse_proxy_text(input, "http", downloaded)
            .0
            .into_iter()
            .map(|r| r.host)
            .collect::<Vec<_>>();
        hosts.sort();
        assert_eq!(hosts, expected);
    }
}

#[test]
fn source_links_are_deduplicated_and_kept_separate_from_endpoints() {
    let (links, text) = split_links(
        "1.2.3.4:80\nhttps://example.com/socks5.txt\nhttp://8.8.8.8:3128\nhttps://example.com/socks5.txt\nhttps://lists.example.org:8443/all?format=text",
    );
    assert_eq!(
        links,
        [
            "https://example.com/socks5.txt",
            "https://lists.example.org:8443/all?format=text"
        ]
    );
    assert_eq!(text, "1.2.3.4:80\nhttp://8.8.8.8:3128");
}

#[test]
fn tls_separators_preserve_peers_without_exposing_login_fragments() {
    for sep in [",", ";", "|", "\n", "\r\n"] {
        let input = format!("https://8.8.4.4:443{sep}http://9.9.9.9:80");
        assert_eq!(urls(&input, "https"), ["http://9.9.9.9:80"]);
        assert!(super::split_links(&input).0.is_empty());
        let v6 = format!("https://alice:secret@8.8.4.4:443{sep}http://[2606:4700::1111]:80");
        assert_eq!(urls(&v6, "https"), ["http://[2606:4700::1111]:80"]);
    }
    for sep in [",", ";", "|"] {
        for tail in ["http://9.9.9.9:80@8.8.4.4:443", "8.8.4.4:443@1.1.1.1:443"] {
            assert!(urls(&format!("https://u:123{sep}{tail}"), "http").is_empty());
        }
    }
    assert_eq!(
        urls("https://8.8.4.4:443\nhttp://bob:other@9.9.9.9:80", "https"),
        ["http://bob:other@9.9.9.9:80"]
    );
    let chain = "https://8.8.4.4:443,".repeat(20000) + "http://9.9.9.9:80;socks4a://1.1.1.1:1080";
    assert_eq!(
        urls(&chain, "https"),
        ["http://9.9.9.9:80", "socks4a://1.1.1.1:1080"]
    );
}

#[test]
fn pasted_lists_preserve_input_order_and_protocol_preference() {
    let source = [
        "# comment",
        "8.8.4.4:3128",
        "socks5://1.1.1.1:1080",
        "http://user:p%40ss@9.9.9.9:8080",
        "1.0.0.1:80 US 120ms",
        "127.0.0.1:8080",
        "192.168.1.5:3128",
        "10.0.0.1:80",
        "localhost:80",
        "junk",
        "8.8.4.4:3128",
        "1.2.3.4:99999",
    ]
    .join("\r\n");
    let (items, _) = parse_proxy_text(&source, "all", false);
    assert_eq!(
        items
            .iter()
            .filter(|r| r.host == "8.8.4.4")
            .map(|r| r.proto.as_str())
            .collect::<Vec<_>>(),
        ["http", "socks5", "socks4"]
    );
    assert_eq!(items.iter().filter(|r| r.host == "1.1.1.1").count(), 1);
    assert_eq!(items[3].url, "socks5://1.1.1.1:1080");
    assert_eq!(items[4].url, "http://9.9.9.9:8080");
    assert_eq!(items[4].proxy, "http://user:p%40ss@9.9.9.9:8080");
    assert!(items.iter().all(|r| matches!(
        r.host.as_str(),
        "8.8.4.4" | "1.1.1.1" | "9.9.9.9" | "1.0.0.1"
    )));
    assert_eq!(urls("5.5.5.5:80", "socks4"), ["socks4://5.5.5.5:80"]);
    assert_eq!(urls("5.5.5.5:80", "https"), ["http://5.5.5.5:80"]);
}

#[test]
fn imported_proxy_formats_preserve_range_and_json_order() {
    let found = |text: &str, hint: &str| {
        parse_proxy_text(text, hint, true)
            .0
            .into_iter()
            .map(|r| r.proxy)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        found(
            "socks5://u1:p1@8.8.8.8:1080 and http://9.9.9.9:80, junk 1.2.3.4.5:6",
            "all"
        ),
        ["socks5://u1:p1@8.8.8.8:1080", "http://9.9.9.9:80"]
    );
    assert_eq!(
        found("8.8.4.4:3128:alice:secret", "socks5"),
        ["socks5://alice:secret@8.8.4.4:3128"]
    );
    assert_eq!(
        found("8.8.4.4:3128:US:elite", "http"),
        ["http://8.8.4.4:3128"]
    );
    assert_eq!(
        found("203.0.113.0/30:8080", "http"),
        ["http://203.0.113.1:8080", "http://203.0.113.2:8080"]
    );
    assert!(found("8.8.0.0/16:8080", "http").is_empty());
    assert_eq!(
        found(
            "<table><tr><td>8.8.4.4</td><td>3128</td><td>US</td></tr></table>",
            "http"
        ),
        ["http://8.8.4.4:3128"]
    );
    let doc = json!({"data":[{"ip":"8.8.4.4","port":"1080","protocols":["socks5","socks4"]},{"host":"9.9.9.9","port":80,"username":"u","password":"p"}]});
    assert_eq!(
        found(&doc.to_string(), "http"),
        [
            "socks5://8.8.4.4:1080",
            "socks4://8.8.4.4:1080",
            "http://u:p@9.9.9.9:80"
        ]
    );
    assert!(found("10.0.0.1:8080\n127.0.0.1:80\n192.168.1.2:3128", "http").is_empty());
    assert_eq!(
        found("8.8.4.4:3128", "all"),
        [
            "http://8.8.4.4:3128",
            "socks5://8.8.4.4:3128",
            "socks4://8.8.4.4:3128"
        ]
    );
}

#[test]
fn credential_delimiters_keep_the_validated_proxy_authority() {
    for input in [
        "http://127.0.0.1:80#@8.8.8.8:8080",
        "http://127.0.0.1:80?@8.8.8.8:8080",
        "http://user:p#fragment@8.8.8.8:8080",
        "http://user:p?query@8.8.8.8:8080",
        "http://user:p%2Fpath%40name@8.8.8.8:8080",
        "http://user:p/path@8.8.8.8:8080",
        "http://user:p@name@8.8.8.8:8080",
        "<table><tr><td>8.8.8.8</td><td>8080:alice:pass#?word</td></tr></table>",
    ] {
        let (items, _) = parse_proxy_text(input, "http", true);
        assert!(!items.is_empty(), "{input}");
        for candidate in items {
            let parsed = Url::parse(&candidate.proxy).unwrap();
            assert_eq!(candidate.host, "8.8.8.8");
            assert_eq!(parsed.host_str(), Some(candidate.host.as_str()));
            assert_eq!(parsed.port(), Some(8080));
            assert!(parsed.query().is_none() && parsed.fragment().is_none());
            assert_eq!(parsed.path(), "/");
            if input.contains("80#@") {
                assert_eq!(decode_once(parsed.password().unwrap()), "80#");
            }
        }
    }
    for host in ["0x7f000001", "2130706433"] {
        assert!(urls(&format!("http://user:secret@{host}:8080"), "http").is_empty());
    }
}

#[tokio::test]
async fn proxy_list_refuses_a_private_redirect_before_a_second_fetch() {
    use axum::{Router, response::Redirect};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = Router::new().fallback(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        async move { Redirect::temporary("/private") }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (rows, error) = fetch_list(
        &reqwest::Client::new(),
        &format!("http://{addr}/list"),
        "all",
    )
    .await;
    server.abort();
    assert!(rows.is_empty());
    assert!(error.unwrap().contains("public"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn public_hosts_reject_embedded_private_addresses_and_limit_many_ranges() {
    for ip in ["::1","0:0:0:0:0:0:0:1","::","fe80::1","fe81::1","febf::1","fc00::1","fd12::1",
        "ff02::1","::ffff:127.0.0.1","::ffff:7f00:1","::ffff:10.0.0.5","::ffff:192.168.1.1",
        "64:ff9b::a00:1","::127.0.0.1"] {
        assert!(!is_public_host(ip),"{ip}");
    }
    for ip in ["2606:4700:4700::1111","2001:4860:4860::8888","::ffff:8.8.8.8","8.8.8.8"] {
        assert!(is_public_host(ip),"{ip}");
    }
    let text=(0..4000).map(|i|format!("{}.{}.1.0/24:8080",1+(i>>8),i&255)).collect::<Vec<_>>().join("\n");
    assert!((1..=12_000).contains(&parse_proxy_text(&text,"http",false).0.len()));
}
