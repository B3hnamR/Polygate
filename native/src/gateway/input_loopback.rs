use super::http::{Backend, dispatch};
use axum::Router;
use tokio::{
    net::TcpListener,
    time::{Duration, timeout},
};

#[tokio::test]
async fn input_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let state = Backend {
        address: address.clone(),
        input_secret: "synthetic-input".into(),
        projection: "unrelated".into(),
        admin_token: String::new(),
        state_dir: std::path::PathBuf::from("nonexistent-fixture-dir"),
        started: std::time::Instant::now(),
        db: sqlx::SqlitePool::connect_lazy("sqlite::memory:").unwrap(),
        url: "http://127.0.0.1:0".into(),
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    };
    let router = Router::new().fallback(dispatch).with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    timeout(Duration::from_secs(10), async {
        let url = format!("http://{address}/_v2/normalize/completions");
        let body = serde_json::json!({"model":"fixture","prompt":"hello 🌊"}).to_string();
        let denied = client.post(&url).body(body.clone()).send().await.unwrap();
        assert_eq!(denied.status(), 404);
        let result = client
            .post(url)
            .header("x-pg-input", "synthetic-input")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), 200);
        let data: serde_json::Value =
            serde_json::from_slice(&result.bytes().await.unwrap()).unwrap();
        assert_eq!(data["chat"]["messages"][0]["content"], "hello 🌊");
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn compatible_redirect_drops_credentials_and_refuses_chat_replay() {
    use axum::{
        http::{HeaderMap, StatusCode},
        response::Redirect,
        routing::get,
    };
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = format!("http://{}/models", destination.local_addr().unwrap());
    let receiver = Router::new().route(
        "/models",
        get(|headers: HeaderMap| async move {
            assert!(!headers.contains_key("authorization"));
            assert!(!headers.contains_key("x-pg-input"));
            StatusCode::NO_CONTENT
        }),
    );
    let target = tokio::spawn(async move { axum::serve(destination, receiver).await });
    let source = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", source.local_addr().unwrap());
    let redirect = Router::new().fallback(move || async move { Redirect::temporary(&to) });
    let origin = tokio::spawn(async move { axum::serve(source, redirect).await });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-pg-input", "fixture".parse().unwrap());
    for path in ["models", "chat/completions"] {
        let mut body = serde_json::json!({"exit":{"kind":"direct"},"url":format!("{base}/{path}"),"token":"synthetic"});
        if path != "models" {
            body["chat"] = serde_json::json!({"model":"fixture"});
        }
        let reply =
            super::compatible::handle(&client, "fixture", &headers, body.to_string().into()).await;
        if path == "models" {
            assert_eq!(reply.unwrap().status(), StatusCode::NO_CONTENT);
        } else {
            assert_eq!(reply.unwrap_err(), StatusCode::BAD_GATEWAY);
        }
    }
    origin.abort();
    target.abort();
}
