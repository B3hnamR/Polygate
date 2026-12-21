//! Standalone Bun-free Axum router assembling native Rust gateway, auth, settings,
//! CRUD, backup, model registry, and route preview services.
//! Exercised end-to-end without spawning `backend/v2-worker.ts`.
#![allow(dead_code)]
use super::admin_crud;
use super::admin_read;
use super::admin_write;
use super::agent_journal::AgentJournal;
use super::dashboard_auth::{self, LoginGate};
use super::http::Backend;
use super::mcp_hub::McpHub;
use super::model_registry::ModelRegistry;
use super::native_diagnostics::EventLogbook;
use super::native_metrics::MetricsStore;
use super::native_notifications::Notifier;
use super::native_relay::RelayPool;
use super::provider_registry::ProviderRegistry;
use super::proxy_pool::ProxyPool;
use super::route_selector::{RouteSelector, Strategy};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::Response,
    routing::any,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub struct StandaloneState {
    pub backend: Backend,
    pub session_key: [u8; 32],
    pub login_gate: Arc<Mutex<LoginGate>>,
    pub models: Arc<ModelRegistry>,
    pub selector: Arc<RouteSelector>,
    pub providers: Arc<ProviderRegistry>,
    pub mcp: Arc<McpHub>,
    pub agent: Arc<Mutex<AgentJournal>>,
    pub events: EventLogbook,
    pub metrics: MetricsStore,
    pub notifier: Notifier,
    pub proxies: ProxyPool,
    pub relays: RelayPool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn is_authed(state: &StandaloneState, headers: &HeaderMap) -> bool {
    let expected = &state.backend.admin_token;
    if !expected.is_empty()
        && let Some(raw) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
    {
        let supplied = raw
            .strip_prefix("Bearer ")
            .or_else(|| raw.strip_prefix("bearer "))
            .unwrap_or(raw);
        if supplied.len() == expected.len()
            && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()))
        {
            return true;
        }
    }
    if let Some(cookie) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())
        && let Some(tok) = dashboard_auth::read_session_cookie(cookie)
        && let Some(settings) = crate::storage::load_settings(&state.backend.state_dir)
    {
        let epoch = dashboard_auth::admin_epoch(&settings);
        return dashboard_auth::check_session(&state.session_key, tok, now_ms(), epoch);
    }
    false
}

fn json_with_cookie(status: StatusCode, body: Value, cookie: String) -> Response {
    let mut resp = super::direct::json_response(status, body);
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

pub async fn dispatch(State(state): State<StandaloneState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let path = parts.uri.path().to_owned();
    let headers = parts.headers;

    if let Some(resp) = super::direct::try_handle(&state.backend, &method, &path, &headers) {
        return resp;
    }
    if method == Method::GET && path == "/readyz" {
        return admin_write::handle_readyz(&state.backend);
    }
    if method == Method::POST && path == "/admin/login" {
        let ip = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("127.0.0.1")
            .to_owned();
        let now = now_ms();
        let wait = state
            .login_gate
            .lock()
            .map(|mut g| g.retry_after_secs(&ip, now))
            .unwrap_or(0);
        if wait > 0 {
            let mut resp = super::direct::json_response(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "error": { "message": "Too many sign-in attempts", "type": "rate_limited" } }),
            );
            if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
            return resp;
        }
        let Ok(bytes) = axum::body::to_bytes(body, 4096).await else {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_body" }),
            );
        };
        let password = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("password").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        if !dashboard_auth::verify_admin_credentials(
            &settings,
            &password,
            &state.backend.admin_token,
        ) {
            if let Ok(mut g) = state.login_gate.lock() {
                g.fail(&ip, now);
            }
            return super::direct::json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": { "message": "Incorrect password", "type": "authentication_error" } }),
            );
        }
        if let Ok(mut g) = state.login_gate.lock() {
            g.clear(&ip);
        }
        let epoch = dashboard_auth::admin_epoch(&settings);
        let tok = dashboard_auth::issue_session(
            &state.session_key,
            now + 7 * dashboard_auth::DAY_MS,
            epoch,
        );
        let cookie = dashboard_auth::format_session_cookie(&tok, "/", false, 7 * 86_400);
        return json_with_cookie(StatusCode::OK, json!({ "ok": true }), cookie);
    }
    if method == Method::POST && path == "/admin/logout" {
        let cookie = dashboard_auth::format_session_cookie("", "/", false, 0);
        return json_with_cookie(StatusCode::OK, json!({ "ok": true }), cookie);
    }

    if path.starts_with("/admin/") && !is_authed(&state, &headers) {
        return super::direct::json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": { "message": "Sign in required", "type": "authentication_error" } }),
        );
    }

    if method == Method::GET && path == "/admin/whoami" {
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "authenticated": true, "mode": "desktop", "passwordManagedByEnv": false }),
        );
    }
    if method == Method::GET && path == "/admin/request" {
        let id = parts
            .uri
            .query()
            .and_then(|q| {
                q.split('&')
                    .find_map(|kv| kv.strip_prefix("id="))
            })
            .unwrap_or("");
        if let Some(r) = state.metrics.find(id) {
            return super::direct::json_response(
                StatusCode::OK,
                json!({
                    "id": r.id,
                    "time": r.time,
                    "model": r.model,
                    "provider": r.provider,
                    "protocol": r.protocol,
                    "route": r.route,
                    "status": r.status,
                    "ms": r.ms,
                    "error": r.error,
                    "detail": {
                        "cooldownsEnabled": true,
                        "route": { "name": r.route, "kind": r.route },
                        "attempts": [{ "response": { "status": r.status } }],
                    },
                }),
            );
        }
        return super::direct::json_response(StatusCode::OK, json!({ "ok": true, "detail": null }));
    }
    if method == Method::GET
        && path == "/admin/settings/public"
        && let Some(raw) = crate::storage::load_settings(&state.backend.state_dir)
    {
        return super::direct::json_response(StatusCode::OK, admin_read::public_settings(&raw));
    }
    if method == Method::POST
        && matches!(
            path.as_str(),
            "/admin/settings"
                | "/admin/checklist/ack"
                | "/admin/backup/export"
                | "/admin/backup/restore"
        )
    {
        return super::direct::handle_post(&state.backend, &path, body).await;
    }
    if method == Method::POST && path == "/admin/providers" {
        let Ok(bytes) = axum::body::to_bytes(body, 1024 * 1024).await else {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_body" }),
            );
        };
        let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_json" }),
            );
        };
        let Some(input) = val.as_object() else {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_json" }),
            );
        };
        let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "no_settings" }),
            );
        };
        return match admin_crud::upsert_provider(&mut settings, input) {
            Ok(saved) => {
                if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                    return super::direct::json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": "save_failed" }),
                    );
                }
                super::direct::json_response(
                    StatusCode::OK,
                    json!({ "ok": true, "provider": saved }),
                )
            }
            Err(e) => super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": e })),
        };
    }
    if method == Method::POST && path == "/admin/route-preview" {
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let strategy = settings
            .get("strategy")
            .and_then(Value::as_str)
            .map(Strategy::parse)
            .unwrap_or(Strategy::Single);
        let enabled: Vec<String> = settings
            .get("providers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                    .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
        let usable = state.models.usable_for_providers(&refs, now_ms() as f64);
        let (order, skipped) =
            state
                .selector
                .select_candidates(&usable, strategy, None, now_ms() as f64);
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "candidates": order, "skipped": skipped }),
        );
    }
    if method == Method::POST && path == "/mcp" {
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        if !super::native_protocols::client_key_allowed(&settings, &headers) {
            return super::direct::json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": { "message": "Invalid API key", "type": "authentication_error" } }),
            );
        }
        return super::native_mcp_http::handle_mcp_post(&state, &headers, body).await;
    }
    if path.starts_with("/v1/") {
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        if !super::native_protocols::client_key_allowed(&settings, &headers) {
            return super::direct::json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": { "message": "Invalid API key", "type": "authentication_error" } }),
            );
        }
    }
    if method == Method::GET && path == "/v1/models" {
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let enabled: Vec<String> = settings
            .get("providers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                    .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
        let mut rows = vec![json!({ "id": "auto", "object": "model", "owned_by": "polygate" })];
        for m in state.models.usable_for_providers(&refs, now_ms() as f64) {
            rows.push(json!({ "id": m.id, "object": "model", "owned_by": m.provider_id }));
        }
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "object": "list", "data": rows }),
        );
    }
    if method == Method::POST && path == "/v1/messages/count_tokens" {
        return super::native_protocols::handle_count_tokens(body).await;
    }
    if method == Method::POST && path == "/v1/messages" {
        return super::native_protocols::handle_protocol_chat(&state, "messages", body).await;
    }
    if method == Method::POST && path == "/v1/responses" {
        return super::native_protocols::handle_protocol_chat(&state, "responses", body).await;
    }
    if method == Method::POST && path == "/v1/chat/completions" {
        return super::native_inference::handle_chat_completions(&state, body).await;
    }
    if let Some(resp) = super::native_admin_routes::try_handle(&state, &method, &path, body).await {
        return resp;
    }
    if method == Method::GET
        && let Some(asset) = super::assets::serve(&path)
    {
        return asset;
    }
    super::direct::json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": { "message": "Endpoint not found", "type": "invalid_request_error" } }),
    )
}

pub fn router(state: StandaloneState) -> Router {
    Router::new().fallback(any(dispatch)).with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::{ModelRecord, ModelState};
    use std::time::Instant;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn serves_full_bun_free_admin_cookie_settings_crud_backup_and_models_flow() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("vault.key"), [0x77u8; 32]).unwrap();
        let (salt, hash) = dashboard_auth::hash_password("native-password-1", None).unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "admin": { "epoch": 1, "password": { "salt": salt, "hash": hash } },
                "providers": [{ "id": "kilo", "enabled": true, "kind": "kilo" }],
                "routes": [{ "id": "direct", "enabled": true, "kind": "direct" }],
                "keys": []
            }),
        )
        .unwrap();

        let models = Arc::new(ModelRegistry::default());
        models.upsert(ModelRecord {
            id: "kilo/free-1".into(),
            provider_id: "kilo".into(),
            upstream_id: "free-1".into(),
            name: "Free 1".into(),
            state: ModelState::Available,
            ..ModelRecord::default()
        });

        let agent_dir = dir.path().join("agent");
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let state = StandaloneState {
            backend: Backend {
                address: "127.0.0.1:0".into(),
                input_secret: "s".into(),
                projection: "p".into(),
                admin_token: "adm-tok".into(),
                state_dir,
                started: Instant::now(),
                db,
                url: "http://127.0.0.1:1".into(),
                client: reqwest::Client::new(),
            },
            session_key: [0x22u8; 32],
            login_gate: Arc::new(Mutex::new(LoginGate::default())),
            models,
            selector: Arc::new(RouteSelector::default()),
            providers: Arc::new(ProviderRegistry::default()),
            mcp: Arc::new(McpHub::default()),
            agent: Arc::new(Mutex::new(AgentJournal::open(&agent_dir).unwrap())),
            events: EventLogbook::default(),
            metrics: MetricsStore::default(),
            notifier: Notifier::default(),
            proxies: ProxyPool::default(),
            relays: RelayPool::default(),
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router(state)).await;
        });

        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // Health & readiness work without Bun worker.
        assert_eq!(
            client
                .get(format!("{base}/health"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .get(format!("{base}/readyz"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        // Unauthenticated admin is refused.
        assert_eq!(
            client
                .get(format!("{base}/admin/whoami"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );

        // Login returns HttpOnly session cookie.
        let login = client
            .post(format!("{base}/admin/login"))
            .json(&json!({ "password": "native-password-1" }))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let set_cookie = login.headers()["set-cookie"].to_str().unwrap().to_owned();
        let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

        // Cookie authorizes whoami + settings + provider CRUD + backup export + route-preview.
        assert_eq!(
            client
                .get(format!("{base}/admin/whoami"))
                .header("cookie", &cookie_pair)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/settings"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "strategy": "round_robin" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/providers"))
                .header("cookie", &cookie_pair)
                .json(
                    &json!({ "id": "p2", "kind": "openai", "enabled": true, "apiKey": "sk-test" })
                )
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        let preview: Value = client
            .post(format!("{base}/admin/route-preview"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(preview["candidates"][0]["id"], "kilo/free-1");

        let models_resp: Value = client
            .get(format!("{base}/v1/models"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(models_resp["data"].as_array().unwrap().len(), 2);

        // Extended Bun-free admin routes: state, routes/keys CRUD, accounts->pool sync, MCP, VPN, Agent.
        assert_eq!(
            client
                .post(format!("{base}/admin/routes"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": "r1", "kind": "proxy", "url": "http://127.0.0.1:8080" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/routes/delete"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": "direct" }))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/keys"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": "k1", "name": "Dev", "value": "pg-test-1" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/accounts"))
                .header("cookie", &cookie_pair)
                .json(&json!({
                    "provider": "zai",
                    "account": { "id": "z1", "token": "jwt-1", "credits": 5.0 }
                }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/mcp/servers"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": "fs", "name": "Files", "enabled": true, "command": "mcp-fs" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/agent/trust"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "path": "C:\\Repo" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        let dash: Value = client
            .get(format!("{base}/admin/state"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(dash["label"], "v2-Rust");
        assert_eq!(dash["server"]["mode"], "desktop");
        assert!(dash["models"].is_array());
        assert!(dash["logs"].is_array());
        assert!(dash["ready"]["issues"].is_array());
        assert!(dash["inboxWarnings"].is_array());
        assert!(dash["routeInfo"].is_object());
        assert!(dash["settings"]["providers"].is_array());
        let metrics_json: Value = client
            .get(format!("{base}/admin/metrics"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        for arr in [
            "hourly",
            "byModel",
            "byRoute",
            "byProvider",
            "byKey",
            "failures",
            "performance",
            "providerHistory",
        ] {
            assert!(metrics_json[arr].is_array(), "metrics.{arr} must be array");
        }
        assert_eq!(dash["poolCounts"]["zai"], 1);
        assert_eq!(dash["mcp"]["servers"].as_array().unwrap().len(), 1);
        assert_eq!(dash["vpn"]["warp"]["state"], "stopped");

        // After creating key k1, unauthenticated /v1/models and /mcp are refused; Bearer k1 passes.
        assert_eq!(
            client
                .get(format!("{base}/v1/models"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            client
                .post(format!("{base}/mcp"))
                .header("authorization", "Bearer pg-test-1")
                .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/v1/messages/count_tokens"))
                .header("x-api-key", "pg-test-1")
                .json(&json!({ "messages": [{ "role": "user", "content": "hi" }] }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        let imp: Value = client
            .post(format!("{base}/admin/accounts/import"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "provider": "qwenwork", "raw": "a@b.com:jwt-q1\na@b.com:jwt-q1\n" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(imp["imported"], 1);
        assert_eq!(imp["duplicates"], 1);
        assert_eq!(
            client
                .get(format!("{base}/admin/diagnostics"))
                .header("cookie", &cookie_pair)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/proxy/check"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "url": "socks5://127.0.0.1:1080" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        let tools_resp: Value = client
            .get(format!("{base}/admin/agent/tools"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(tools_resp["tools"].as_array().unwrap().len(), 5);
        let oauth: Value = client
            .post(format!("{base}/admin/oauth/start"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "callbackPath": "/cb" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(oauth["redirectUrl"].as_str().unwrap().contains("/cb"));
        assert_eq!(oauth["challenge"].as_str().unwrap().len(), 43);

        // Core & provider UI workspace routes work natively against isolated shards.
        for (ep, check) in [
            ("/admin/state", "state"),
            ("/admin/pool", "pool"),
            ("/admin/relays/report?days=7", "relays"),
            ("/admin/warp/status", "warp"),
            ("/admin/psiphon/status", "psiphon"),
            ("/admin/surfshark/status", "surfshark"),
            ("/admin/mcp", "mcp"),
            ("/admin/events", "events"),
            ("/admin/freebuff", "freebuff"),
            ("/admin/zai/doctor", "doctor"),
            ("/admin/zai/doctor/repair", "repair"),
            ("/admin/zai/client-sync", "client-sync"),
        ] {
            let body: Value = client
                .get(format!("{base}{ep}"))
                .header("cookie", &cookie_pair)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            match check {
                "state" => {
                    assert!(body["checks"].is_object());
                    assert!(body["routeInfo"].is_object());
                    assert_eq!(body["server"]["mode"], "desktop");
                    assert!(body["ready"]["checklist"].is_array());
                }
                "pool" => {
                    assert!(body["api"]["gate"].is_number());
                    assert!(body["entries"].is_array());
                    assert!(body["counts"]["all"].is_number());
                }
                "relays" => assert!(body["relays"].is_array()),
                "warp" => {
                    assert!(body["tunnels"].is_array());
                    assert!(body["helper"]["installed"].is_boolean());
                    assert!(body["config"]["split"].is_string());
                }
                "psiphon" => {
                    assert!(body["regions"].is_array());
                    assert!(body["available"].is_array());
                    assert!(body["config"]["regions"].is_array());
                }
                "surfshark" => {
                    assert!(body["regions"].is_array());
                    assert!(body["servers"].is_array());
                    assert!(body["keys"]["saved"].is_boolean());
                }
                "mcp" => {
                    assert!(body["builtinTools"].is_array());
                    assert!(body["servers"].is_array());
                }
                "events" => {
                    assert!(body["entries"].is_array());
                    assert!(body["sources"].is_array());
                    assert!(body["levels"].is_object());
                }
                "freebuff" => {
                    assert!(body["deviceWorker"]["running"].is_boolean());
                    assert!(body["pool"]["cooling"].is_number());
                    assert!(body["ads"]["requests"].is_number());
                }
                "doctor" => assert!(body["checks"].is_array()),
                "repair" => assert!(body["running"].is_boolean()),
                "client-sync" => assert!(body["modelsMissingFlag"].is_array()),
                _ => unreachable!(),
            }
        }
        for ep in [
            "/admin/zai",
            "/admin/freebuff",
            "/admin/deepai",
            "/admin/qwenwork/accounts",
            "/admin/workbuddy/accounts",
            "/admin/metrics",
            "/admin/updates",
            "/admin/events/export",
            "/admin/https",
            "/admin/warp/status",
        ] {
            assert_eq!(
                client
                    .get(format!("{base}{ep}"))
                    .header("cookie", &cookie_pair)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200,
                "GET {ep} failed"
            );
        }
        assert_eq!(
            client
                .post(format!("{base}/admin/chains/save"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": "fast", "models": ["kilo/free-1"] }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        // Wave 2 isolated provider workspace routes.
        for ep in [
            "/admin/zai/doctor",
            "/admin/zai/claims/status",
            "/admin/zai/autogen",
            "/admin/zai/generator",
            "/admin/zai/proxies",
            "/admin/freebuff/account/session",
            "/admin/freebuff/threads",
            "/admin/freebuff/proposals",
            "/admin/deepai/routing",
            "/admin/qwenwork/signup",
        ] {
            assert_eq!(
                client
                    .get(format!("{base}{ep}"))
                    .header("cookie", &cookie_pair)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200,
                "GET {ep} failed"
            );
        }
        assert_eq!(
            client
                .post(format!("{base}/admin/qwenwork/mail/blocked/clear"))
                .header("cookie", &cookie_pair)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        // Wave 3 VPN/proxy/relay/MCP/misc routes.
        assert_eq!(
            client
                .post(format!("{base}/admin/proxies/import"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "proxies": ["socks5://127.0.0.1:1080", "ftp://bad"] }))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()["imported"],
            1
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/mcp/servers/toggle"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": "fs", "enabled": false }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .get(format!("{base}/admin/surfshark/keys"))
                .header("cookie", &cookie_pair)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .get(format!("{base}/admin/browser/install"))
                .header("cookie", &cookie_pair)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        // Wave 1 Agent UI routes (sessions, trust, rules, models, engine).
        let eng: Value = client
            .get(format!("{base}/admin/agent/engine"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(eng["state"], "not_installed");
        let created: Value = client
            .post(format!("{base}/admin/agent/session/create"))
            .header("cookie", &cookie_pair)
            .json(&json!({ "title": "Night test", "folder": "C:\\demo" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_owned();
        let sess_list: Value = client
            .get(format!("{base}/admin/agent/sessions"))
            .header("cookie", &cookie_pair)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sess_list["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(
            client
                .post(format!("{base}/admin/agent/session/delete"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "id": sid }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/agent/trust/allow"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "folder": "C:\\demo" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .post(format!("{base}/admin/agent/trust/revoke"))
                .header("cookie", &cookie_pair)
                .json(&json!({ "folder": "C:\\demo" }))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
}
