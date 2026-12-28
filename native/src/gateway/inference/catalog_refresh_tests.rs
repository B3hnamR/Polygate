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
