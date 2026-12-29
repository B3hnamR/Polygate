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
