//! Feature-flag bootstrap for switching the desktop gateway from hybrid Bun-worker
//! proxying to the standalone Bun-free Rust server (`native_server::router`).
//! Defaults to `false` until full live parity verification completes.
#![allow(dead_code)]
use super::agent_journal::AgentJournal;
use super::dashboard_auth::LoginGate;
use super::http::Backend;
use super::mcp_hub::McpHub;
use super::model_registry::ModelRegistry;
use super::native_server::{self, StandaloneState};
use super::provider_registry::ProviderRegistry;
use super::route_selector::RouteSelector;
use axum::Router;
use ring::rand::{SecureRandom, SystemRandom};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub fn native_only_enabled() -> bool {
    matches!(
        std::env::var("POLYGATE_NATIVE_ONLY").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// Constructs the standalone Bun-free Axum router with isolated per-provider state.
pub fn build_native_router(backend: Backend, agent_dir: &Path) -> std::io::Result<Router> {
    let mut session_key = [0u8; 32];
    SystemRandom::new()
        .fill(&mut session_key)
        .map_err(|_| std::io::Error::other("Cannot generate session key"))?;
    let state = StandaloneState {
        backend,
        session_key,
        login_gate: Arc::new(Mutex::new(LoginGate::default())),
        models: Arc::new(ModelRegistry::default()),
        selector: Arc::new(RouteSelector::default()),
        providers: Arc::new(ProviderRegistry::default()),
        mcp: Arc::new(McpHub::default()),
        agent: Arc::new(Mutex::new(AgentJournal::open(agent_dir)?)),
    };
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
        let _router = build_native_router(backend, &dir.path().join("agent")).unwrap();
        assert!(!native_only_enabled());
    }
}
