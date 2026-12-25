//! Feature-flag bootstrap for switching the desktop gateway from hybrid Bun-worker
//! proxying to the standalone Bun-free Rust server (`native_server::router`).
//! Defaults to `true` (Bun-free native Rust); set `POLYGATE_NATIVE_ONLY=0` to opt out.
#![allow(dead_code)]
use super::account_store;
use super::agent_journal::AgentJournal;
use super::dashboard_auth::LoginGate;
use super::http::Backend;
use super::mcp_hub::McpHub;
use super::model_registry::ModelRegistry;
use super::native_diagnostics::EventLogbook;
use super::native_keys::KeyGate;
use super::native_notifications::Notifier;
use super::native_relay::RelayPool;
use super::native_server::{self, StandaloneState};
use super::provider_registry::ProviderRegistry;
use super::proxy_pool::ProxyPool;
use super::route_selector::RouteSelector;
use axum::Router;
use ring::rand::{SecureRandom, SystemRandom};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub fn native_only_enabled() -> bool {
    !matches!(
        std::env::var("POLYGATE_NATIVE_ONLY").as_deref(),
        Ok("0") | Ok("false")
    )
}

/// Constructs the standalone Bun-free Axum router with isolated per-provider state.
pub fn build_native_router(
    backend: Backend,
    agent_dir: &Path,
    keys: KeyGate,
) -> std::io::Result<Router> {
    let mut session_key = [0u8; 32];
    if let Ok(vk) = std::fs::read(backend.state_dir.join("vault.key"))
        && !vk.is_empty()
    {
        let mac_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &vk);
        let tag = ring::hmac::sign(&mac_key, b"polygate-session-key-v1");
        session_key.copy_from_slice(tag.as_ref());
    } else {
        SystemRandom::new()
            .fill(&mut session_key)
            .map_err(|_| std::io::Error::other("Cannot generate session key"))?;
    }
    let oc_cfg = super::opencode_service::ServiceConfig {
        cache_file: Some(backend.state_dir.join("opencode-identity.json")),
        ..Default::default()
    };
    let providers = Arc::new(ProviderRegistry::new(oc_cfg));
    if let Some(settings) = crate::storage::load_settings(&backend.state_dir) {
        let needs_zai_base_fix = settings
            .get("providers")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|arr| {
                arr.iter().any(|p| {
                    p.get("id").and_then(serde_json::Value::as_str) == Some("zai")
                        && p.get("baseUrl")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|u| {
                                u.trim()
                                    .trim_end_matches('/')
                                    .eq_ignore_ascii_case("https://chat.z.ai")
                            })
                })
            });
        if needs_zai_base_fix {
            let _ = crate::storage::update_settings(&backend.state_dir, |s| {
                if let Some(arr) = s
                    .get_mut("providers")
                    .and_then(serde_json::Value::as_array_mut)
                    && let Some(p) = arr.iter_mut().find(|p| {
                        p.get("id").and_then(serde_json::Value::as_str) == Some("zai")
                    })
                    && let Some(obj) = p.as_object_mut()
                {
                    obj.insert(
                        "baseUrl".into(),
                        serde_json::json!(super::native_zai_client::ZAI_BASE),
                    );
                }
                Ok::<_, ()>(())
            });
        }
        account_store::sync_into_pool(&settings, "zai", &providers.zai.pool);
        account_store::sync_into_pool(&settings, "qwenwork", &providers.qwenwork.pool);
        account_store::sync_into_pool(&settings, "workbuddy", &providers.workbuddy.pool);
        account_store::sync_into_pool(&settings, "deepai", &providers.deepai.pool);
        account_store::sync_into_pool(&settings, "freebuff", &providers.freebuff.pool);
    }
    let models = Arc::new(ModelRegistry::default());
    // Hydrate cached OpenCode Free models immediately without blocking startup on network I/O.
    let snap = providers.opencode.snapshot();
    for id in providers.opencode.active_free_models() {
        let facts = snap.models.get(&id.to_ascii_lowercase());
        let name = facts
            .map(|f| f.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(id.as_str())
            .to_owned();
        models.upsert(super::model_registry::ModelRecord {
            id: format!("opencode/{id}"),
            provider_id: "opencode".to_owned(),
            upstream_id: id,
            name,
            state: super::model_registry::ModelState::Available,
            tools: facts.is_none_or(|f| f.tools),
            reasoning: facts.is_some_and(|f| f.reasoning),
            context: facts.and_then(|f| f.context_limit).unwrap_or(0),
            priority: 100,
            ..Default::default()
        });
    }
    let proxies = ProxyPool::default();
    proxies.load_from_file(&backend.state_dir.join("proxy-pool.json"));
    let mcp = McpHub::default();
    if let Some(servers) = crate::storage::load_settings(&backend.state_dir)
        .and_then(|s| s.get("mcp").and_then(|m| m.get("servers")).and_then(serde_json::Value::as_array).cloned())
    {
        for item in servers {
            if let Ok(entry) = serde_json::from_value::<super::mcp_hub::McpServerEntry>(item) {
                mcp.upsert_server(entry);
            }
        }
    }
    let spawn_bg = backend.address != "127.0.0.1:0" && !backend.address.ends_with(":0");
    let metrics = if spawn_bg {
        super::native_metrics::MetricsStore::with_persistence(&backend.state_dir)
    } else {
        super::native_metrics::MetricsStore::default()
    };
    let mut journal = AgentJournal::open(agent_dir)?;
    if let Some(boot_settings) = crate::storage::load_settings(&backend.state_dir) {
        if let Some(arr) = boot_settings
            .pointer("/agent/trustedFolders")
            .and_then(serde_json::Value::as_array)
        {
            for f in arr.iter().filter_map(serde_json::Value::as_str) {
                journal.trust_workspace(f);
            }
        }
        if let Some(arr) = boot_settings
            .pointer("/agent/folders")
            .and_then(serde_json::Value::as_array)
        {
            for item in arr {
                if item.get("trusted").and_then(serde_json::Value::as_bool) == Some(true)
                    && let Some(f) = item.get("folder").and_then(serde_json::Value::as_str)
                {
                    journal.trust_workspace(f);
                }
            }
        }
    }
    let events=if spawn_bg {EventLogbook::open(&backend.state_dir)} else {EventLogbook::default()};
    let state = StandaloneState {
        backend,
        session_key,
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models,
        selector: Arc::new(RouteSelector::default()),
        providers,
        mcp: Arc::new(mcp),
        agent: Arc::new(Mutex::new(journal)),
        events,
        metrics,
        notifier: Notifier::default(),
        proxies,
        relays: RelayPool::default(),
        captcha_cards: super::native_captcha_cards::CaptchaCardHub::default(),
        zai_generator: super::native_zai_generator::ZaiGeneratorHub::default(),
        keys,
    };
    let bg_state = state.clone();
    if spawn_bg && tokio::runtime::Handle::try_current().is_ok() {
        tokio::spawn(super::native_probe_routes::schedule(state.clone()));
        let hydrate_metrics = state.metrics.clone();
        tokio::spawn(async move {
            hydrate_metrics.hydrate_from_sqlite().await;
        });
        let catalog_state = state.clone();
        tokio::spawn(async move {
            loop {
                let settings =
                    crate::storage::load_settings(&catalog_state.backend.state_dir).unwrap_or_default();
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let _ = super::native_catalog_sync::sync_from_settings(
                    &catalog_state.backend.client,
                    &catalog_state.providers,
                    &catalog_state.models,
                    &catalog_state.proxies,
                    &settings,
                    None,
                    now_ms,
                )
                .await;
                let mins = settings
                    .get("refreshMinutes")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(30)
                    .clamp(5, 1440);
                tokio::time::sleep(std::time::Duration::from_secs(mins * 60)).await;
            }
        });
        super::native_zai_maint::spawn_zai_background_loops(bg_state.clone());
        super::native_extra_vpn_routes::spawn_auto_start(bg_state);
    }
    Ok(native_server::router(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[tokio::test]
    async fn builds_standalone_bun_free_router_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let backend = Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "adm".into(),
            state_dir: dir.path().join("state"),
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        };
        let _router = build_native_router(backend, &dir.path().join("agent"), KeyGate::default())
            .unwrap();
        assert!(native_only_enabled());
    }
}
