use super::*;
use crate::gateway::native_deepai_stream::{build_deepai_headers, machine_fingerprint};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn deepai_manual_exchange_retries_transient_errors_only_and_is_single_use() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [7u8; 32]).unwrap();
    crate::storage::save_settings(
        root,
        json!({"providers":[],"keys":[],"deepai":{"accounts":[]}}),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app=Router::new().route("/deepai_code/desktop_auth/exchange/v2/",axum::routing::post(move |axum::Json(body):axum::Json<Value>| {
        let n=count.fetch_add(1,Ordering::SeqCst);
        async move {
            assert_eq!(body["code_verifier"].as_str().unwrap().len(),43);
            let status=match n {
                0=>StatusCode::CONFLICT,
                1=>StatusCode::SERVICE_UNAVAILABLE,
                2|3=>StatusCode::OK,
                _=>StatusCode::UNAUTHORIZED,
            };
            (status,axum::Json(json!({"api_key":format!("fixture-{n}"),"username":format!("user-{n}"),"is_pro":true})))
        }
    }));
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let hub = DeepaiLoginHub::default();
    let pool = PoolCoordinator::new(Default::default());
    let client = reqwest::Client::new();
    let mut ids = Vec::new();
    for n in [2, 3, 4] {
        let st = hub
            .start(
                client.clone(),
                Exit::Direct {},
                Some(origin.clone()),
                root.into(),
                pool.clone(),
            )
            .await;
        let state = st["authUrl"]
            .as_str()
            .unwrap()
            .split("state=")
            .nth(1)
            .unwrap();
        let exit = Exit::Direct {};
        let redeem = || {
            hub.redeem_manual(
                "fixture-code",
                state,
                &client,
                &exit,
                Some(&origin),
                root,
                &pool,
            )
        };
        let result = redeem().await;
        assert_eq!(calls.load(Ordering::SeqCst), n + 1);
        if n == 4 {
            assert_eq!(result.unwrap_err().0, 401);
            break;
        }
        let status = result.unwrap();
        assert_eq!(status["status"], "succeeded");
        assert_eq!(status["account"]["name"], format!("user-{n}"));
        assert_eq!(status["account"]["isPro"], true);
        assert_eq!(redeem().await.unwrap_err().0, 409);
        let id = status["account"]["machineId"].as_str().unwrap();
        uuid::Uuid::parse_str(id).unwrap();
        let h = build_deepai_headers("fixture", "", Some(id), None, None, None, false);
        assert_eq!(h["x-deepai-code-machine"], machine_fingerprint(id));
        assert_eq!(h["x-deepai-code-theos"], "9");
        assert_eq!(h["user-agent"], "node");
        ids.push(id.to_owned());
    }
    assert_eq!(pool.total_count(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_ne!(machine_fingerprint(&ids[0]), machine_fingerprint(&ids[1]));
    assert_eq!(
        machine_fingerprint("ABC-123"),
        machine_fingerprint(" abc-123 ")
    );
    assert_eq!(machine_fingerprint("ABC-123").len(), 64);
    task.abort();
}
