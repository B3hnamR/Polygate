use super::*;
use axum::{Json, Router, routing::get};
use serde_json::json;
use tokio::net::TcpListener;

#[tokio::test]
async fn kilo_refresh_reconciles_only_successful_catalogs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/error/models",get(||async {axum::http::StatusCode::SERVICE_UNAVAILABLE}))
        .route("/broken/models",get(||async {Json(json!({"data":[{"id":"new","isFree":true},{"id":null,"isFree":true}]}))}))
        .route("/empty/models",get(||async {Json(json!({"data":[]}))}))
        .route("/success/models",get(||async {Json(json!({"data":[
            {"id":"current","isFree":true},{"id":"new","isFree":true},{"id":"paid","isFree":false}
        ]}))}));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let models = ModelRegistry::default();
    for (provider, id) in [("kilo", "old"), ("kilo", "current"), ("other", "keep")] {
        models.upsert(ModelRecord {
            id: format!("{provider}/{id}"),
            provider_id: provider.into(),
            upstream_id: id.into(),
            state: ModelState::Available,
            priority: 7,
            latency: 12,
            ..Default::default()
        });
    }
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let exit = Exit::Direct {};
    for case in ["error", "broken"] {
        let error = sync_kilo_models_via_exit(
            &client,
            &exit,
            &models,
            &format!("{base}/{case}"),
            None,
            &[],
        )
        .await
        .unwrap_err();
        assert!(
            error.contains(if case == "broken" {
                "invalid_entry"
            } else {
                "503"
            }),
            "{error}"
        );
        assert_eq!(models.get("kilo/old").unwrap().state, ModelState::Available);
        assert!(models.get("kilo/new").is_none());
    }
    let url = format!("{base}/success");
    assert_eq!(
        sync_kilo_models_via_exit(&client, &exit, &models, &url, None, &[])
            .await
            .unwrap(),
        2
    );
    let current = models.get("kilo/current").unwrap();
    assert_eq!(
        (current.priority, current.latency, current.state),
        (7, 12, ModelState::Available)
    );
    assert_eq!(models.get("kilo/new").unwrap().state, ModelState::Unchecked);
    assert!(models.get("kilo/paid").is_none());
    assert!(models.get("kilo/old").is_none());
    models.record_outcome("kilo/old", 200, false, true, 0, 0.0, 100);
    assert!(models.get("kilo/old").is_none());
    for id in ["current", "kilo/current"] {
        assert_eq!(
            sync_kilo_models_via_exit(&client, &exit, &models, &url, None, &[id.into()])
                .await
                .unwrap(),
            1
        );
        assert!(models.get("kilo/new").is_none());
        assert!(models.get("kilo/current").is_some());
    }
    assert_eq!(
        sync_kilo_models_via_exit(
            &client,
            &exit,
            &models,
            &format!("{base}/empty"),
            None,
            &["current".into()]
        )
        .await
        .unwrap(),
        0
    );
    assert_eq!(models.all().len(), 1);
    assert!(models.get("other/keep").is_some());
    // A completion arriving after retirement must not reinsert the old model.
    models.record_outcome("kilo/current", 200, false, true, 0, 0.0, 100);
    assert!(models.get("kilo/current").is_none());
    sync_kilo_models_via_exit(&client, &exit, &models, &url, None, &[])
        .await
        .unwrap();
    let restored = models.get("kilo/current").unwrap();
    assert_eq!(restored.state, ModelState::Unchecked);
    assert_eq!(restored.latency, 0);
    assert_ne!(restored.priority, current.priority);
    server.abort();
}

#[tokio::test]
async fn compatible_omissions_keep_recent_success_and_revive_absent_models() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/all/models",
            get(|| async {
                Json(json!({"data":[{"id":"a","name":"A","context_length":32000},"b"]}))
            }),
        )
        .route(
            "/part/models",
            get(|| async { Json(json!({"data":[{"id":"a"}]})) }),
        )
        .route("/empty/models", get(|| async { Json(json!({"data":[]})) }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let models = ModelRegistry::default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let sync = async |path: &str, manual: &[String]| {
        sync_openai_compat_models_via_exit(
            &client,
            &Exit::Direct {},
            &models,
            "remote",
            &format!("{base}/{path}"),
            None,
            None,
            Some(manual),
        )
        .await
    };
    assert_eq!(sync("all", &[]).await.unwrap(), 2);
    let mut a = models.get("remote/a").unwrap();
    assert_eq!((a.name.as_str(), a.context), ("A", 32000));
    a.priority = 7;
    models.upsert(a);
    assert!(
        sync("empty", &[])
            .await
            .unwrap_err()
            .contains("empty catalog")
    );
    for id in ["remote/a", "remote/b"] {
        assert_eq!(models.get(id).unwrap().state, ModelState::Unchecked);
    }
    sync("part", &[]).await.unwrap();
    let b = || models.get("remote/b").unwrap();
    assert_eq!(b().state, ModelState::Unavailable);
    assert!(b().error.unwrap().contains("Absent"));
    assert_eq!(models.get("remote/a").unwrap().priority, 7);
    sync("all", &[]).await.unwrap();
    assert_eq!(b().state, ModelState::Unchecked);
    assert!(b().error.is_none());
    let now = crate::gateway::native_keys::now_ms();
    for (age, expected) in [
        (0, ModelState::Available),
        (8 * 86_400_000, ModelState::Unavailable),
    ] {
        let mut row = b();
        row.state = ModelState::Available;
        row.checked_at = now - age;
        models.upsert(row);
        sync("part", &[]).await.unwrap();
        assert_eq!(b().state, expected);
        if age == 0 {
            assert!(b().error.is_none());
        }
    }
    sync("all", &[]).await.unwrap();
    assert_eq!(sync("no-catalog", &["custom".into()]).await.unwrap(), 1);
    assert!(models.get("remote/custom").is_some());
    assert_eq!(b().state, ModelState::Unchecked);
    assert!(
        sync("no-catalog", &[])
            .await
            .unwrap_err()
            .contains("Catalog HTTP 404")
    );
    assert_eq!(models.all().len(), 3);
    server.abort();
}

#[test]
fn refresh_keeps_learned_limits_and_ranking_without_freezing_advertised_limits() {
    let models = ModelRegistry::default();
    let row = |output| ModelRecord {
        id: "sample/old".into(),
        provider_id: "sample".into(),
        upstream_id: "old".into(),
        priority: 50,
        score: 70,
        output,
        ..Default::default()
    };
    models.upsert(row(0));
    models.learn_output("sample/old", "old", 4096);
    for (advertised, expected) in [(8192, 4096), (1024, 1024), (8192, 4096)] {
        let mut next = row(advertised);
        next.priority = 100;
        next.score = 20;
        models
            .publish_compatible("sample", vec![next], false, true, 0)
            .unwrap();
        let m = models.get("sample/old").unwrap();
        assert_eq!(
            (m.priority, m.score, m.output, m.learned_output),
            (50, 70, expected, 4096)
        );
    }
    models.upsert(row(4096));
    models.refresh(row(8192));
    assert_eq!(models.get("sample/old").unwrap().output, 8192);
}
