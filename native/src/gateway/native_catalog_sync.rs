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
    let snap = providers.opencode.snapshot();
    let ids = providers.opencode.active_free_models();
    for id in &ids {
        let facts = snap.models.get(&id.to_ascii_lowercase());
        let name = facts
            .map(|f| f.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(id.as_str())
            .to_owned();
        models.upsert(ModelRecord {
            id: format!("opencode/{id}"),
            provider_id: "opencode".to_owned(),
            upstream_id: id.clone(),
            name,
            state: ModelState::Available,
            tools: facts.is_none_or(|f| f.tools),
            reasoning: facts.is_some_and(|f| f.reasoning),
            context: facts.and_then(|f| f.context_limit).unwrap_or(0),
            priority: 100,
            ..ModelRecord::default()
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
    sync_kilo_models_via_exit(client, &Exit::Direct {}, models, base_url, api_key).await
}

pub(super) async fn sync_kilo_models_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    models: &ModelRegistry,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<usize, String> {
    let found = kilo_service::fetch_catalog_via_exit(client, exit, base_url, api_key).await?;
    for m in &found {
        models.upsert(ModelRecord {
            id: format!("kilo/{}", m.id),
            provider_id: "kilo".to_owned(),
            upstream_id: m.id.clone(),
            name: m.name.clone(),
            state: ModelState::Available,
            tools: m.tool_call,
            reasoning: m.reasoning,
            context: m.context_length,
            priority: 100,
            ..ModelRecord::default()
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
    sync_openai_compat_models_via_exit(
        client,
        &Exit::Direct {},
        models,
        provider_id,
        base_url,
        api_key,
    )
    .await
}

pub(super) async fn sync_openai_compat_models_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    models: &ModelRegistry,
    provider_id: &str,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<usize, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req =
        super::native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?;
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
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_owned();
            models.upsert(ModelRecord {
                id: format!("{provider_id}/{id}"),
                provider_id: provider_id.to_owned(),
                upstream_id: id.to_owned(),
                name,
                state: ModelState::Available,
                priority: 100,
                ..ModelRecord::default()
            });
            count += 1;
        }
    }
    Ok(count)
}

/// Discovers models for all enabled providers (or a single `provider_filter`) from `settings`.
pub async fn sync_from_settings(
    client: &reqwest::Client,
    providers: &ProviderRegistry,
    models: &ModelRegistry,
    proxies: &super::proxy_pool::ProxyPool,
    settings: &Value,
    provider_filter: Option<&str>,
    now_ms: u64,
) -> (usize, Vec<String>) {
    let entries = settings
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let targets: Vec<Value> = entries
        .into_iter()
        .filter(|p| {
            let id = p.get("id").and_then(Value::as_str).unwrap_or("");
            let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            match provider_filter {
                Some(filter) => id == filter,
                None => enabled,
            }
        })
        .collect();
    let mut total = 0usize;
    let mut errors = Vec::new();
    for p in targets {
        let id = p.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = p.get("kind").and_then(Value::as_str).unwrap_or("");
        let base_url = p.get("baseUrl").and_then(Value::as_str).unwrap_or("");
        let api_key = p.get("apiKey").and_then(Value::as_str);
        let prov_route = p.get("routeId").and_then(Value::as_str);
        match (kind, id) {
            ("free", _) | (_, "opencode") => {
                let exit = match super::native_exit_resolver::resolve_exit(
                    settings, prov_route, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                let n = sync_opencode_models(providers, models, exit).await;
                if n == 0 {
                    errors.push(format!("{id}: no active free models found"));
                }
                total += n;
            }
            ("kilo", _) | (_, "kilo") => {
                let exit = match super::native_exit_resolver::resolve_exit(
                    settings, prov_route, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                let url = if base_url.is_empty() {
                    kilo_service::KILO_BASE
                } else {
                    base_url
                };
                match sync_kilo_models_via_exit(client, &exit, models, url, api_key).await {
                    Ok(n) => total += n,
                    Err(e) => errors.push(format!("{id}: {e}")),
                }
            }
            ("openai", _) | ("opencode", _) if !base_url.is_empty() => {
                let exit = match super::native_exit_resolver::resolve_exit(
                    settings, prov_route, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                match sync_openai_compat_models_via_exit(
                    client, &exit, models, id, base_url, api_key,
                )
                .await
                {
                    Ok(n) => total += n,
                    Err(e) => errors.push(format!("{id}: {e}")),
                }
            }
            ("freebuff", _) | (_, "freebuff") => {
                let cached = providers.freebuff.cached_models();
                for mid in &cached {
                    models.upsert(ModelRecord {
                        id: format!("freebuff/{mid}"),
                        provider_id: "freebuff".to_owned(),
                        upstream_id: mid.clone(),
                        name: mid.clone(),
                        state: ModelState::Available,
                        priority: 100,
                        ..ModelRecord::default()
                    });
                }
                total += cached.len();
            }
            _ => {}
        }
    }
    (total, errors)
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
