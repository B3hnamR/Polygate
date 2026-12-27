use super::compatible::handle;
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
};
use flate2::read::GzDecoder;
use serde_json::json;
use std::io::Read;
use tokio::net::TcpListener;

const CHAT: &str = r#"{"temperature":0.0, "text":"\u0061☃","stream":true}"#;

async fn exchange(frame: String) -> Result<axum::response::Response, StatusCode> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "synthetic".parse().unwrap());
    handle(&client, "synthetic", &headers, Body::from(frame)).await
}

#[tokio::test]
async fn bearer_payload_survives_both_encodings() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/api/v1/chat/completions",
        post(|headers: HeaderMap, body: Bytes| async move {
            assert_eq!(headers["authorization"], "Bearer example");
            assert_eq!(headers["x-freebuff-device-sig"], "fixture");
            assert!(!headers.contains_key("x-pg-input"));
            let mut text = String::new();
            if let Some(encoding) = headers.get("content-encoding") {
                assert_eq!(encoding, "gzip");
                GzDecoder::new(body.as_ref())
                    .read_to_string(&mut text)
                    .unwrap();
            } else {
                text = String::from_utf8(body.to_vec()).unwrap();
            }
            assert_eq!(text, CHAT);
            "data: [DONE]\n\n"
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    for gzip in [false, true] {
        let transport = json!({"operation":"bearerChat","gzip":gzip,"headers":{
            "authorization":"Bearer example","content-type":"application/json","x-freebuff-device-sig":"fixture"}});
        let frame = format!(
            r#"{{"exit":{{"kind":"direct"}},"url":"http://{address}/api/v1/chat/completions","freebuff":{transport},"chat":{CHAT}}}"#
        );
        let reply = exchange(frame).await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(reply.headers()["x-pg-upstream"], "1");
        assert_eq!(
            to_bytes(reply.into_body(), 1024).await.unwrap().as_ref(),
            b"data: [DONE]\n\n"
        );
    }
    task.abort();
}

#[tokio::test]
async fn web_credentials_do_not_follow_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/api/auth/session",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["cookie"], "fixture=1");
                assert!(!headers.contains_key("authorization"));
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [("location", "/unreachable")],
                )
            }),
        )
        .route(
            "/api/chat/threads/example",
            delete(|| async { StatusCode::NO_CONTENT }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    for (path, operation, status) in [
        ("auth/session", "webRead", StatusCode::TEMPORARY_REDIRECT),
        (
            "chat/threads/example",
            "deleteThread",
            StatusCode::NO_CONTENT,
        ),
    ] {
        let frame = json!({"exit":{"kind":"direct"},"url":format!("http://{address}/api/{path}"),
            "freebuff":{"operation":operation,"headers":{"cookie":"fixture=1"},"gzip":false}});
        assert_eq!(exchange(frame.to_string()).await.unwrap().status(), status);
    }
    task.abort();
}

#[tokio::test]
async fn reject_conflicting_credentials_paths_and_transport_fields() {
    let base = json!({"exit":{"kind":"direct"},"url":"http://127.0.0.1:1/api/chat/threads",
        "freebuff":{"operation":"webRead","headers":{"cookie":"fixture=1"},"gzip":false}});
    for (pointer, value) in [
        ("/freebuff/operation", json!("deleteThread")),
        ("/freebuff/gzip", json!(true)),
        (
            "/url",
            json!("http://127.0.0.1:1/api/auth/session?target=x"),
        ),
        ("/url", json!("http://127.0.0.1:1/api/v1/chat/completions")),
    ] {
        let mut frame = base.clone();
        *frame.pointer_mut(pointer).unwrap() = value;
        assert_eq!(
            exchange(frame.to_string()).await.unwrap_err(),
            StatusCode::BAD_REQUEST
        );
    }
    for key in [
        "authorization",
        "host",
        "x-pg-input",
        "x-relay-key",
        "content-encoding",
        "x-freebuff-device-key",
    ] {
        let mut frame = base.clone();
        frame["freebuff"]["headers"][key] = json!("conflict");
        assert_eq!(
            exchange(frame.to_string()).await.unwrap_err(),
            StatusCode::BAD_REQUEST
        );
    }
    for (field, value) in [("token", json!("token")), ("chat", json!({}))] {
        let mut frame = base.clone();
        frame[field] = value;
        assert_eq!(
            exchange(frame.to_string()).await.unwrap_err(),
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn web_projection_replaces_wire_headers_and_preserves_http_failures() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router=Router::new().route("/api/chat/stream",post(|headers:HeaderMap|async move{
        let (status,body)=if headers["cookie"]=="ok=1"{
            (StatusCode::OK,"data: {\"type\":\"delta\",\"text\":\"answer\"}\n\ndata: {\"type\":\"done\"}\n\n")
        }else{(StatusCode::CONFLICT,"chat moved")};
        (status,[("x-pg-freebuff-stream","spoof"),("etag","original")],body)
    }));
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    for cookie in ["ok=1", "ok=0"] {
        let frame = json!({"exit":{"kind":"direct"},"url":format!("http://{address}/api/chat/stream"),
            "chat":{},"freebuff":{"operation":"webStream","gzip":false,
            "headers":{"cookie":cookie,"content-type":"application/json"}}});
        let reply = exchange(frame.to_string()).await.unwrap();
        if cookie == "ok=1" {
            assert_eq!(reply.headers()["x-pg-freebuff-stream"], "1");
            assert!(!reply.headers().contains_key("content-length"));
            assert!(!reply.headers().contains_key("etag"));
            let body = to_bytes(reply.into_body(), 4096).await.unwrap();
            let text = std::str::from_utf8(&body).unwrap();
            assert!(text.contains("\"content\":\"answer\""));
            assert_eq!(text.matches("[DONE]").count(), 1);
        } else {
            assert_eq!(reply.status(), StatusCode::CONFLICT);
            assert!(!reply.headers().contains_key("x-pg-freebuff-stream"));
            assert_eq!(
                to_bytes(reply.into_body(), 4096).await.unwrap().as_ref(),
                b"chat moved"
            );
        }
    }
    task.abort();
}

#[tokio::test]
async fn device_key_register_validates_bearer_and_forwards_json() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/api/v1/freebuff/device-keys",
        post(|headers: HeaderMap, body: axum::body::Bytes| async move {
            assert_eq!(headers["authorization"], "Bearer fb-tok");
            assert_eq!(headers["content-type"], "application/json");
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["publicKey"], "pub-1");
            assert_eq!(v["client"], "cli");
            (StatusCode::OK, axum::Json(json!({"keyId": "dk-1"})))
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await });
    let frame = json!({
        "exit": {"kind": "direct"},
        "url": format!("http://{address}/api/v1/freebuff/device-keys"),
        "chat": {"publicKey": "pub-1", "client": "cli"},
        "freebuff": {
            "operation": "deviceKeyRegister",
            "gzip": false,
            "headers": {"authorization": "Bearer fb-tok", "content-type": "application/json"}
        }
    });
    let reply = exchange(frame.to_string()).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let bad = json!({
        "exit": {"kind": "direct"},
        "url": format!("http://{address}/api/v1/freebuff/device-keys"),
        "chat": {"publicKey": "pub-1"},
        "freebuff": {
            "operation": "deviceKeyRegister",
            "gzip": false,
            "headers": {"content-type": "application/json"}
        }
    });
    assert_eq!(
        exchange(bad.to_string()).await.unwrap_err(),
        StatusCode::BAD_REQUEST
    );
    task.abort();
}
