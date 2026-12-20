use super::http::{Backend, dispatch};
use axum::Router;
use tokio::{
    net::TcpListener,
    process::Command,
    time::{Duration, timeout},
};

#[tokio::test]
#[ignore = "runs the Bun adapter against a temporary Axum listener"]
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
    let mut child = Command::new("bun");
    child
        .current_dir("..")
        .args([
            "test",
            "./scripts/input-reference.test.ts",
            "./scripts/compatible-loopback.test.ts",
        ])
        .env("PG_INPUT_TEST_PARENT", address)
        .env_remove("PG_PARITY_DIR")
        .kill_on_drop(true);
    let result = timeout(Duration::from_secs(30), child.status()).await;
    server.abort();
    assert!(result.unwrap().unwrap().success());
}
