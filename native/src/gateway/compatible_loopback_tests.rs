use super::*;
use axum::{
    http::Uri,
    response::{IntoResponse, Redirect},
};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn pooled_streams_validate_paths_keep_private_headers_local_and_reject_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, h: HeaderMap, body: String| {
        log.lock().unwrap().push((uri.path().to_string(), h, body));
        async move {
            if uri.path().starts_with("/redirect/") {
                Redirect::temporary("/unexpected").into_response()
            } else {
                (
                    [("content-type", "text/event-stream")],
                    "data: hello 🌊\n\ndata: [DONE]\n\n",
                )
                    .into_response()
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "synthetic".parse().unwrap());
    let chat = json!({"model":"one","stream":true,"messages":[]});
    let send = |kind: &str, path: &str, extra: Option<&str>| {
        let mut fields = json!({"authorization":"Bearer demo","content-type":"application/json"});
        if let Some(key) = extra {
            fields[key] = json!("invalid");
        }
        let mut frame = json!({"exit":{"kind":"direct"},"url":format!("{base}{path}"),"chat":chat});
        if kind == "openai" {
            frame["token"] = json!("demo");
        } else {
            frame["provider"] = json!({"kind":kind,"headers":fields});
        }
        handle(
            &client,
            "synthetic",
            &headers,
            Body::from(frame.to_string()),
        )
    };
    let messages = "/zcode-plan/anthropic/v1/messages";
    for (kind, path) in [
        ("openai", "/chat/completions"),
        ("workbuddy", "/v2/chat/completions"),
        ("qwenwork", "/v1/messages"),
        ("qwenwork", "/v1/chat/completions"),
        ("zai", messages),
    ] {
        let reply = send(kind, path, None).await.unwrap();
        let data = to_bytes(reply.into_body(), 1024).await.unwrap();
        assert_eq!(
            data.as_ref(),
            "data: hello 🌊\n\ndata: [DONE]\n\n".as_bytes()
        );
        let (actual, h, body) = seen.lock().unwrap().pop().unwrap();
        assert_eq!(actual, path);
        assert_eq!(h["authorization"], "Bearer demo");
        assert!(!h.contains_key("x-pg-input"));
        assert_eq!(body, chat.to_string());
    }
    for (kind, path, key) in [
        ("zai", "/v1/messages", None),
        ("zai", messages, Some("x-device-mid")),
        ("qwenwork", "/v1/messages", Some("x-pg-input")),
    ] {
        assert_eq!(
            send(kind, path, key).await.unwrap_err(),
            StatusCode::BAD_REQUEST
        );
    }
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(
        send("workbuddy", "/redirect/v2/chat/completions", None)
            .await
            .unwrap_err(),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    server.abort();
}

fn caller() -> (reqwest::Client, HeaderMap) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "synthetic".parse().unwrap());
    (client, headers)
}

#[tokio::test]
async fn direct_and_proxied_streams_release_the_socket_when_cancelled() {
    use futures_util::StreamExt;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        time::{Duration, timeout},
    };
    for (proxy, cancel) in [(false, false), (false, true), (true, true)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let target = if proxy {
            "http://example.invalid"
        } else {
            &base
        };
        let exit = if proxy {
            json!({"kind":"proxy","url":base})
        } else {
            json!({"kind":"direct"})
        };
        let raw =
            r#"{"exit":EXIT,"url":"TARGET/v1/chat/completions","token":"demo","chat":{"x":2.00}}"#
                .replace("EXIT", &exit.to_string())
                .replace("TARGET", target);
        let (client, headers) = caller();
        let (release, gate) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(br#"{"x":2.00}"#) {
                assert!(request.len() < 8192);
                request.push(socket.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with(if proxy {
                "POST http://example.invalid/v1/chat/completions "
            } else {
                "POST /v1/chat/completions "
            }));
            assert!(!request.contains("synthetic"));
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nfirst",
                )
                .await
                .unwrap();
            gate.await.unwrap();
            if cancel {
                match socket.read_u8().await.unwrap_err().kind() {
                    std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted => (),
                    other => panic!("expected closed stream, got {other:?}"),
                }
            } else {
                socket.write_all(b"last").await.unwrap();
            }
        });
        timeout(Duration::from_secs(5), async {
            let reply = handle(&client, "synthetic", &headers, Body::from(raw))
                .await
                .unwrap();
            let mut stream = reply.into_body().into_data_stream();
            let mut first = Vec::new();
            while first.len() < 5 {
                first.extend_from_slice(&stream.next().await.unwrap().unwrap());
            }
            assert_eq!(first, b"first");
            release.send(()).unwrap();
            if !cancel {
                let mut tail = Vec::new();
                while let Some(part) = stream.next().await {
                    tail.extend_from_slice(&part.unwrap());
                }
                assert_eq!(tail, b"last");
            }
            drop(stream);
            server.await.unwrap();
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn catalog_refusal_and_transport_failure_are_distinct_and_never_replay() {
    let (client, headers) = caller();
    for proxy in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let url = if proxy {
            "http://example.invalid/models".to_owned()
        } else {
            format!("{base}/models")
        };
        let exit = if proxy {
            json!({"kind":"proxy","url":base})
        } else {
            json!({"kind":"direct"})
        };
        let raw = json!({"exit":exit,"url":url,"token":"demo"}).to_string();
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits = seen.clone();
        let app = Router::new().fallback(move |uri: Uri| {
            hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move {
                assert_eq!(
                    uri.to_string(),
                    if proxy {
                        "http://example.invalid/models"
                    } else {
                        "/models"
                    }
                );
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "9"), ("connection", "close")],
                    "limit",
                )
            }
        });
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let send = || handle(&client, "synthetic", &headers, Body::from(raw.clone()));
        drop(send());
        for invalid in [json!({"kind":"proxy","url":""}), json!({"kind":"missing"})] {
            let frame = json!({"url":url,"exit":invalid});
            assert_eq!(
                handle(
                    &client,
                    "synthetic",
                    &headers,
                    Body::from(frame.to_string())
                )
                .await
                .unwrap_err(),
                StatusCode::BAD_REQUEST
            );
        }
        let reply = send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(reply.headers()["retry-after"], "9");
        assert_eq!(to_bytes(reply.into_body(), 1024).await.unwrap(), "limit");
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
        task.abort();
        let _ = task.await;
        assert_eq!(send().await.unwrap_err(), StatusCode::BAD_GATEWAY);
    }
}

#[tokio::test]
async fn relay_redirect_and_pooled_refusal_do_not_replay_or_mix_secrets() {
    let (client, headers) = caller();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, h: HeaderMap, body: String| {
        log.lock().unwrap().push((uri.path().to_owned(), h, body));
        async move {
            if uri.path() == "/relay" {
                Redirect::temporary("/unexpected").into_response()
            } else {
                (StatusCode::BAD_REQUEST, "provider refusal").into_response()
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let relay = json!({"exit":{"kind":"relay","url":format!("{base}/relay"),"key":"relay-secret"},"url":"https://example.org/v1/models","token":"provider-secret"});
    let reply = handle(
        &client,
        "synthetic",
        &headers,
        Body::from(relay.to_string()),
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), StatusCode::TEMPORARY_REDIRECT);
    let (path, h, _) = seen.lock().unwrap().pop().unwrap();
    assert_eq!(path, "/relay");
    assert_eq!(h["x-relay-key"], "relay-secret");
    assert_eq!(h["authorization"], "Bearer provider-secret");
    assert_eq!(h["x-relay-target"], "https://example.org");
    assert_eq!(h["x-relay-path"], "/v1/models");
    assert!(!h.contains_key("x-pg-input"));
    for (kind, path) in [
        ("workbuddy", "/v2/chat/completions"),
        ("qwenwork", "/v1/messages"),
    ] {
        let chat = json!({"messages":[],"model":"example","stream":true});
        let raw = json!({"exit":{"kind":"direct"},"url":format!("{base}{path}"),"provider":{"kind":kind,"headers":{"authorization":"Bearer fixture","content-type":"application/json"}},"chat":chat});
        let reply = handle(&client, "synthetic", &headers, Body::from(raw.to_string()))
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            to_bytes(reply.into_body(), 1024).await.unwrap(),
            "provider refusal"
        );
        let (actual, h, body) = seen.lock().unwrap().pop().unwrap();
        assert_eq!(actual, path);
        assert_eq!(body, chat.to_string());
        assert_eq!(h["authorization"], "Bearer fixture");
        assert!(!h.contains_key("x-pg-input") && !h.contains_key("x-relay-key"));
    }
    assert!(seen.lock().unwrap().is_empty());
    server.abort();
}
