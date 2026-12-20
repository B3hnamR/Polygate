//! Native Bun-free live catalog discovery orchestrator populating `ModelRegistry`.
//! Supports OpenCode Free (BoringSSL), Kilo Gateway, Freebuff, and OpenAI-compatible `/models`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::kilo_service;
use super::model_registry::{ModelRecord, ModelRegistry, ModelState};
use super::provider_registry::ProviderRegistry;
use serde_json::Value;

pub async fn sync_opencode_models(
    providers: &ProviderRegistry,
    models: &ModelRegistry,
    exit: Exit,
) -> usize {
    let (_rel, _) = providers.opencode.refresh(exit).await;
    let ids = providers.opencode.active_free_models();
    for id in &ids {
        models.upsert(ModelRecord {
            id: format!("opencode/{id}"),
            provider_id: "opencode".to_owned(),
            upstream_id: id.clone(),
            state: ModelState::Available,
            fail_count: 0,
            cooldown_until: 0.0,
            error: None,
        });
    }
    ids.len()
}

pub async fn sync_kilo_models(
    client: &reqwest::Client,
    models: &ModelRegistry,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<usize, String> {
    let found = kilo_service::fetch_catalog(client, base_url, api_key).await?;
    for m in &found {
        models.upsert(ModelRecord {
            id: format!("kilo/{}", m.id),
            provider_id: "kilo".to_owned(),
            upstream_id: m.id.clone(),
            state: ModelState::Available,
            fail_count: 0,
            cooldown_until: 0.0,
            error: None,
        });
    }
    Ok(found.len())
}

pub async fn sync_openai_compat_models(
    client: &reqwest::Client,
    models: &ModelRegistry,
    provider_id: &str,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<usize, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = client.get(&url);
    if let Some(k) = api_key.filter(|s| !s.is_empty()) {
        req = req.bearer_auth(k);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
    let list = doc
        .get("data")
        .or_else(|| doc.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| "Missing model list".to_owned())?;
    let mut count = 0usize;
    for entry in list {
        if let Some(id) = entry.get("id").and_then(Value::as_str)
            && !id.trim().is_empty()
        {
            models.upsert(ModelRecord {
                id: format!("{provider_id}/{id}"),
                provider_id: provider_id.to_owned(),
                upstream_id: id.to_owned(),
                state: ModelState::Available,
                fail_count: 0,
                cooldown_until: 0.0,
                error: None,
            });
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn discovers_kilo_and_openai_models_into_registry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/kilo/models",
                get(|| async {
                    axum::Json(json!({
                        "data": [
                            { "id": "free-1", "isFree": true },
                            { "id": "paid-1", "isFree": false }
                        ]
                    }))
                }),
            )
            .route(
                "/openai/models",
                get(|| async { axum::Json(json!({ "data": [{ "id": "gpt-test" }] })) }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let reg = ModelRegistry::default();
        assert_eq!(
            sync_kilo_models(&client, &reg, &format!("http://{addr}/kilo"), None)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sync_openai_compat_models(
                &client,
                &reg,
                "custom",
                &format!("http://{addr}/openai"),
                None
            )
            .await
            .unwrap(),
            1
        );
        assert!(reg.get("kilo/free-1").is_some());
        assert!(reg.get("kilo/paid-1").is_none());
        assert!(reg.get("custom/gpt-test").is_some());
    }
}
