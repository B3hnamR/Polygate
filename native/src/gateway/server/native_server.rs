//! Standalone Bun-free Axum router assembling native Rust gateway, auth, settings,
//! CRUD, backup, model registry, and route preview services.
#![allow(dead_code)]
use super::admin_crud;
use super::admin_read;
use super::admin_write;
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
use super::route_selector::RouteSelector;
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
    pub events: EventLogbook,
    pub metrics: MetricsStore,
    pub notifier: Notifier,
    pub proxies: ProxyPool,
    pub relays: RelayPool,
    pub captcha_cards: super::native_captcha_cards::CaptchaCardHub,
    pub zai_generator: super::native_zai_generator::ZaiGeneratorHub,
    pub keys: super::native_keys::KeyGate,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn is_bearer_manager(state: &StandaloneState, headers: &HeaderMap) -> bool {
    let expected = &state.backend.admin_token;
    if expected.is_empty() {
        return false;
    }
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let supplied = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .unwrap_or(raw);
    supplied.len() == expected.len() && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()))
}

fn is_authed(state: &StandaloneState, headers: &HeaderMap) -> bool {
    if is_bearer_manager(state, headers) {
        return true;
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

// Only the real TLS accept loop sets this attribute. Never trust a forwarded
// scheme, and never modify an upstream provider's unrelated cookies.
fn secure_dashboard_cookie(response: &mut Response) {
    let axum::http::header::Entry::Occupied(mut cookies) =
        response.headers_mut().entry(header::SET_COOKIE)
    else {
        return;
    };
    for header in cookies.iter_mut() {
        let Ok(raw) = header.to_str() else { continue };
        if raw
            .split_once('=')
            .is_some_and(|(key, _)| key == dashboard_auth::SESSION_COOKIE)
            && !raw
                .split(';')
                .skip(1)
                .any(|s| s.trim().eq_ignore_ascii_case("secure"))
            && let Ok(mut secured) = HeaderValue::from_str(&format!("{raw}; Secure"))
        {
            secured.set_sensitive(true);
            *header = secured;
        }
    }
}

pub async fn dispatch(State(state): State<StandaloneState>, req: Request) -> Response {
    let prefix = super::dashboard_path::configured();
    #[cfg(test)]
    let prefix = req.extensions().get::<super::dashboard_path::TestPrefix>().map(|v| v.0.clone()).unwrap_or(prefix);
    let target = super::dashboard_path::resolve(&req, &prefix);
    let is_api = {
        let p = target.path.as_str();
        p.starts_with("/v1/") || p == "/mcp" || p.starts_with("/mcp/")
    };
    let dashboard = target.path.starts_with("/admin/");
    let secure = dashboard && req.extensions().get::<super::native_tls_server::TlsConnection>().is_some();
    let writing = dashboard && req.method() != Method::GET;
    // Keep the large route future out of both the Axum handler and task-local
    // guard frames. Debug builds otherwise exhaust a worker stack during probes.
    let ip = super::client_address::address(&req);
    let manager = is_bearer_manager(&state, req.headers());
    // Never log arbitrary paths, request bodies, credentials or query values.
    let audit = (writing && req.method() == Method::POST && is_authed(&state, req.headers()))
        .then(|| (state.events.clone(), target.path.clone()));
    let models = (req.method() == Method::GET && target.path == "/v1/models")
        .then(|| state.events.clone());
    let task = super::client_address::scope(ip, manager, Box::pin(dispatch_inner(state, req, target)));
    let mut resp = if writing { crate::storage::guard_admin(task).await } else { task.await };
    if secure { secure_dashboard_cookie(&mut resp); }
    let status = resp.status().as_u16();
    if let Some((events, path)) = audit {
        events.record_admin(&path, status);
    }
    if status >= 400 && let Some(events) = models {
        events.record("requests", format!("{status} GET /v1/models"), status);
    }
    resp.headers_mut()
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    resp.headers_mut()
        .entry(header::REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("no-referrer"));
    if is_api {
        super::direct::attach_cors_headers(&mut resp);
    }
    resp
}

fn is_same_origin(headers: &HeaderMap, tls: bool) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else { return true };
    let Ok(origin) = origin.to_str() else { return false };
    if origins.next().is_some() { return false; }
    let origin = origin.trim();
    if std::env::var("POLYGATE_DEV").as_deref() == Ok("1") && origin == "http://127.0.0.1:5173" {
        return true;
    }
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let scheme = if tls { "https://" } else { "http://" };
    origin.strip_prefix(scheme).is_some_and(|authority| {
        !authority.is_empty() && authority.eq_ignore_ascii_case(host.trim())
    })
}

async fn dispatch_inner(state: StandaloneState, req: Request, target: super::dashboard_path::Target) -> Response {
    if !super::native_host::allowed(&req,&state.backend.state_dir){
        return super::direct::json_response(StatusCode::FORBIDDEN,json!({"error":"Unrecognized Host header. Configure POLYGATE_ALLOWED_HOSTS for this hostname."}));
    }
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let path = target.path;
    let headers = parts.headers;

    if method == Method::GET
        && let Some(token) = path.strip_prefix("/.well-known/acme-challenge/")
        && super::native_https::validate_acme_token(token).is_ok()
    {
        return match super::native_acme::lookup_http01_challenge(token) {
            Some(key_auth) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/plain")
                .body(axum::body::Body::from(key_auth))
                .unwrap_or_else(|_| axum::response::IntoResponse::into_response(StatusCode::INTERNAL_SERVER_ERROR)),
            None => axum::response::IntoResponse::into_response(StatusCode::NOT_FOUND),
        };
    }

    if !path.starts_with("/v1/")
        && path != "/mcp"
        && !path.starts_with("/mcp/")
        && !is_same_origin(&headers, parts.extensions.get::<super::native_tls_server::TlsConnection>().is_some())
    {
        return super::direct::json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": { "message": "Cross-origin request refused", "type": "invalid_request_error" } }),
        );
    }

    if let Some(redirect) = target.redirect { return redirect; }
    if let Some(resp) = super::direct::try_handle(&state.backend, &method, &path, &headers) {
        return resp;
    }
    if method == Method::GET && path == "/readyz" {
        return admin_write::handle_readyz(&state.backend);
    }
    if method == Method::GET && path == "/metrics" {
        if !is_authed(&state, &headers) {
            return super::direct::json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": { "message": "Sign in required", "type": "authentication_error" } }),
            );
        }
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let enabled = settings
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let models_ready = state
            .models
            .all()
            .iter()
            .filter(|m| m.state != super::model_registry::ModelState::Unavailable)
            .count();
        let routes_up = settings
            .get("routes")
            .and_then(Value::as_array)
            .map_or(0, |arr| {
                arr.iter()
                    .filter(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                    .count()
            });
        let text = state.metrics.prometheus_text(
            now_ms(),
            state.backend.started.elapsed().as_secs(),
            enabled,
            models_ready,
            routes_up,state.keys.counts(),
        );
        return Response::builder()
            .status(StatusCode::OK)
            .header(
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            )
            .header(header::CACHE_CONTROL, "no-store")
            .body(axum::body::Body::from(text))
            .unwrap_or_else(|_| {
                super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "metrics_build_failed" }),
                )
            });
    }
    if method == Method::POST && path == "/admin/login" {
        let ip = super::client_address::current();
        let Ok(bytes) = axum::body::to_bytes(body, 4096).await else {
            return super::direct::json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "bad_body" }),
            );
        };
        let password = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("password").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        // Finish reading the body before serializing password verification.
        // Parallel readers must not all pass the same pre-verification check.
        let mut gate = state.login_gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_ms();
        let wait = gate.retry_after_secs(&ip, now);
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
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        if !dashboard_auth::verify_admin_credentials(
            &settings,
            &password,
            &state.backend.admin_token,
        ) {
            gate.fail(&ip, now);
            return super::direct::json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": { "message": "Incorrect password", "type": "authentication_error" } }),
            );
        }
        gate.clear(&ip);
        drop(gate);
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

    if method == Method::GET && path == "/admin/whoami" {
        return super::direct::json_response(
            StatusCode::OK,
            json!({
                "authenticated": is_authed(&state, &headers),
                "mode": super::DASHBOARD_MODE,
                "passwordManagedByEnv": false,
            }),
        );
    }

    if path.starts_with("/admin/") && !is_authed(&state, &headers) {
        return super::direct::json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": { "message": "Sign in required", "type": "authentication_error" } }),
        );
    }
    if method == Method::POST && path == "/admin/reset-password" {
        if !is_bearer_manager(&state, &headers) {
            return super::direct::json_response(
                StatusCode::FORBIDDEN,
                json!({ "error": "Only the local manager can reset the password" }),
            );
        }
        let Ok(bytes) = axum::body::to_bytes(body, 4096).await else {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_body" }),
            );
        };
        let next = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("password").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        if next.chars().count() < 12 {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "Password must be at least 12 characters" }),
            );
        }
        let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "no_settings" }),
            );
        };
        let Ok((salt, hash)) = dashboard_auth::hash_password(&next, None) else {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "hash_failed" }),
            );
        };
        let _ = dashboard_auth::bump_epoch(&mut settings);
        if let Some(root) = settings.as_object_mut() {
            let admin = root.entry("admin").or_insert_with(|| json!({}));
            if let Some(aobj) = admin.as_object_mut() {
                aobj.insert("password".into(), json!({ "salt": salt, "hash": hash }));
            }
        }
        if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "save_failed" }),
            );
        }
        return super::direct::json_response(StatusCode::OK, json!({ "ok": true }));
    }
    if method == Method::POST && path == "/admin/shutdown" {
        if !is_bearer_manager(&state, &headers) {
            return super::direct::json_response(
                StatusCode::FORBIDDEN,
                json!({ "error": "Only the local manager can shut down the gateway" }),
            );
        }
        state.keys.save(&state.backend.state_dir);
        super::native_tls_server::shutdown();
        let _ = super::native_warp::disconnect(&state);
        let _ = super::native_psiphon::disconnect(&state);
        let _ = super::native_surfshark::disconnect(&state);
        super::native_extra_vpn_routes::stop_all_on_shutdown(&state);
        if std::env::var("POLYGATE_TEST_NO_EXIT").as_deref() != Ok("1") {
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                std::process::exit(0);
            });
        }
        return super::direct::json_response(StatusCode::OK, json!({ "ok": true }));
    }
    if method == Method::POST
        && matches!(
            path.as_str(),
            "/admin/zai/account/password"
                | "/admin/zai/generator/workers/password"
                | "/admin/zai/generator/workers/open-log"
        )
        && (headers.contains_key("x-forwarded-for")
            || headers.contains_key("forwarded")
            || headers.contains_key("x-real-ip"))
    {
        return super::direct::json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": "This action is available on the gateway computer only" }),
        );
    }
    if method == Method::GET && path == "/admin/pool" {
        return super::native_core_ui_routes::pool_json(&state, parts.uri.query().unwrap_or(""));
    }
    if method == Method::GET && path == "/admin/events" {
        return super::native_admin_ext::events_json(&state, parts.uri.query().unwrap_or(""));
    }
    if method == Method::GET && path == "/admin/zai/captcha-cards" {
        let kind = parts
            .uri
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("kind=")))
            .filter(|k| matches!(*k, "manual" | "autogen"));
        return super::direct::json_response(StatusCode::OK, state.captcha_cards.list(kind));
    }
    if method == Method::GET && path == "/admin/zai/captcha-cards/wait" {
        let query = parts.uri.query().unwrap_or("");
        let id = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("id="))
            .map(str::trim)
            .unwrap_or("");
        if id.is_empty() {
            return super::direct::json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "id is required" }),
            );
        }
        let timeout_ms = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("timeoutMs="))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(25_000);
        return super::direct::json_response(
            StatusCode::OK,
            state.captcha_cards.wait(id, timeout_ms).await,
        );
    }
    if method == Method::GET
        && let Some((id, which)) =
            super::native_captcha_cards::CaptchaCardHub::parse_image_path(&path)
    {
        return match state.captcha_cards.image(id, which) {
            Ok((bytes, mime)) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CONTENT_LENGTH, bytes.len().to_string())
                .header(header::CACHE_CONTROL, "private, max-age=300")
                .body(axum::body::Body::from(bytes))
                .unwrap_or_else(|_| {
                    super::direct::json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": "image_build_failed" }),
                    )
                }),
            Err((st, msg)) => super::direct::json_response(
                StatusCode::from_u16(st).unwrap_or(StatusCode::NOT_FOUND),
                json!({ "error": msg }),
            ),
        };
    }
    if method == Method::POST
        && matches!(
            path.as_str(),
            "/admin/zai/captcha-cards/publish"
                | "/admin/zai/captcha-cards/solve"
                | "/admin/zai/captcha-cards/refresh"
                | "/admin/zai/captcha-cards/abandon"
                | "/admin/zai/captcha-cards/resolve"
        )
    {
        let limit = if path.ends_with("/publish") {
            4 * 1024 * 1024
        } else {
            256 * 1024
        };
        let Ok(bytes) = axum::body::to_bytes(body, limit).await else {
            return super::direct::json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "too_large" }),
            );
        };
        let val: Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
        let id = val.get("id").and_then(Value::as_str).unwrap_or("");
        let res = match path.as_str() {
            "/admin/zai/captcha-cards/publish" => state
                .captcha_cards
                .publish(&val)
                .map(|cid| json!({ "id": cid })),
            "/admin/zai/captcha-cards/solve" => state
                .captcha_cards
                .solve(id, val.get("distance").and_then(Value::as_f64)),
            "/admin/zai/captcha-cards/refresh" => state.captcha_cards.refresh(id),
            "/admin/zai/captcha-cards/abandon" => state.captcha_cards.abandon(id),
            _ => Ok(state
                .captcha_cards
                .resolve(id, val.get("outcome").and_then(Value::as_str).unwrap_or(""))),
        };
        return match res {
            Ok(doc) => super::direct::json_response(StatusCode::OK, doc),
            Err((st, msg)) => super::direct::json_response(
                StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_REQUEST),
                json!({ "error": msg }),
            ),
        };
    }
    if method == Method::GET && path == "/admin/zai/generator/logs" {
        let id = parts
            .uri
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("id=")))
            .unwrap_or("");
        let live_logs = state.zai_generator.logs_for(id);
        let logs = if !live_logs.is_empty() {
            json!(live_logs)
        } else {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            s.get("zai")
                .and_then(|z| z.get("workers"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|w| w.get("id").and_then(Value::as_str) == Some(id))
                })
                .and_then(|w| w.get("logs"))
                .cloned()
                .unwrap_or_else(|| json!([]))
        };
        return super::direct::json_response(StatusCode::OK, json!({ "id": id, "logs": logs }));
    }
    if method == Method::GET && path == "/admin/diagnostics" {
        let data = super::native_diagnostics::requests(&state, parts.uri.query().unwrap_or("")).await;
        return super::direct::json_response(StatusCode::OK, data);
    }
    if method == Method::GET && path == "/admin/metrics" {
        let q = parts.uri.query().unwrap_or("");
        let hours = q
            .split('&')
            .find_map(|kv| kv.strip_prefix("range="))
            .map(|r| match r {
                "1h" => 1,
                "6h" => 6,
                "12h" => 12,
                _ => 24,
            })
            .unwrap_or(24);
        let now = now_ms();
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        return super::direct::json_response(
            StatusCode::OK,
            state.metrics.metrics_json_with_settings(
                now,
                state.backend.started.elapsed().as_secs(),
                state.providers.pool_counts(now),
                state.events.query(None, None, 50).len(),
                hours,
                Some(&settings),
            ),
        );
    }
    if method == Method::GET && path == "/admin/events/export" {
        return super::native_admin_ext::events_export_response(
            &state,
            parts.uri.query().unwrap_or(""),
        );
    }
    if method == Method::GET && path == "/admin/usage" {
        let days = parts
            .uri
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("days=")))
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&d| matches!(d, 7 | 30 | 90 | 365))
            .unwrap_or(30);
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let mut labels=json!({"account":{},"key":{}});
        for key in settings["keys"].as_array().into_iter().flatten(){
            let name=key["name"].as_str().unwrap_or_default();
            if let Some(id)=key["id"].as_str(){labels["key"][id]=json!(name);}
            labels["key"][name]=json!(name);
        }
        for kind in ["zai","deepai","qwenwork","freebuff","workbuddy"]{
            for account in settings[kind]["accounts"].as_array().into_iter().flatten(){
                if let Some(id)=account["id"].as_str().or_else(||account["uid"].as_str()){
                    labels["account"][id]=json!(super::native_metrics_db::account_label(Some(&settings),id));
                }
            }
        }
        let now=now_ms();
        let data=crate::analytics::usage(&state.backend.db,days as usize,now as i64,&labels).await.unwrap_or_else(|_|state.metrics.usage_json_with_settings(days,now,Some(&settings)));
        return super::direct::json_response(StatusCode::OK,data);
    }
    if method == Method::GET && path == "/admin/relays/report" {
        let days = parts
            .uri
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("days=")))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(7)
            .clamp(1, 90);
        let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let now=now_ms();
        let history=super::relay_history::daily(&state.backend.db,now,days).await.unwrap_or_default();
        return super::direct::json_response(
            StatusCode::OK,
            state.metrics.relay_report_from_history(days,now,Some(&settings),&history),
        );
    }
    if method == Method::GET && path == "/admin/request" {
        let id = parts
            .uri
            .query()
            .and_then(|q| url::form_urlencoded::parse(q.as_bytes())
                .find(|(key, _)| key == "id")
                .map(|(_, value)| value))
            .unwrap_or_default();
        if let Some(r) = state.metrics.find(&id) {
            let detail = r.detail.clone().unwrap_or_else(|| {
                json!({
                    "cooldownsEnabled": false,
                    "route": { "name": r.route, "kind": r.route },
                    "attempts": [{ "response": { "status": r.status } }],
                })
            });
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
                    "detail": detail,
                }),
            );
        }
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "Request not found" }),
        );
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
        // Usage totals must not be written over a backup that is being restored.
        let response = if matches!(path.as_str(), "/admin/backup/restore" | "/admin/backup/export") {
            let restore = path == "/admin/backup/restore";
            let limit = if restore { 16 * 1024 * 1024 } else { 1024 * 1024 };
            let Ok(bytes) = axum::body::to_bytes(body, limit).await else {
                return super::direct::json_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({ "error": { "message": "Request body too large", "type": "invalid_request_error" } }),
                );
            };
            let manager = cfg!(feature = "desktop") || is_bearer_manager(&state, &headers);
            if !manager && let Err(reply) = super::backup_access::confirm(&state, &bytes, now_ms()) {
                return *reply;
            }
            if restore {
                state.keys.replacing(|| admin_write::handle_backup_restore(&state.backend, &bytes, manager))
            } else {
                return admin_write::handle_backup_export(&state.backend, &bytes);
            }
        } else {
            super::direct::handle_post(&state, &path, body).await
        };
        if path == "/admin/backup/restore" && !response.status().is_success() {
            return response;
        }
        if let Some(saved) = crate::storage::load_settings(&state.backend.state_dir) {
            state.keys.resize(&saved);
            if path == "/admin/backup/restore" {
                for (prov, pool) in [
                    ("zai", &state.providers.zai.pool),
                    ("qwenwork", &state.providers.qwenwork.pool),
                    ("workbuddy", &state.providers.workbuddy.pool),
                    ("deepai", &state.providers.deepai.pool),
                    ("freebuff", &state.providers.freebuff.pool),
                ] {
                    super::account_store::sync_into_pool(&saved, prov, pool);
                }
                let entries: Vec<super::mcp_hub::McpServerEntry> = saved
                    .pointer("/mcp/servers")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| serde_json::from_value(item.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                state.mcp.replace_servers(entries);
            } else if path == "/admin/settings"
                && saved.get("cooldowns") == Some(&Value::Bool(false))
            {
                state.models.reset_cooldowns();
            }
        }
        return response;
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
        let result = crate::storage::update_settings(&state.backend.state_dir, |settings| {
            admin_crud::upsert_provider(settings, input)
        });
        return match result {
            Err(_) => super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "save_failed" }),
            ),
            Ok(Ok(mut saved)) => {
                let id = saved
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                state.models.refreshes.invalidate(&id);
                if let Some(obj) = saved.as_object_mut()
                    && obj
                        .get("apiKey")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                {
                    obj.insert("apiKey".into(), json!("••••••••"));
                }
                super::direct::json_response(
                    StatusCode::OK,
                    json!({ "ok": true, "id": id, "provider": saved }),
                )
            }
            Ok(Err(e)) => super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": e })),
        };
    }
    if method == Method::POST && path == "/admin/route-preview" {
        let req_bytes = axum::body::to_bytes(body, 256 * 1024).await.unwrap_or_default();
        let req_val: Value = serde_json::from_slice(&req_bytes).unwrap_or(json!({}));
        return super::native_admin_ext::route_preview_json(&state, &req_val);
    }
    if path == "/mcp" || path.starts_with("/mcp/") {
        let key = match state.keys.authorize(&state.backend.state_dir, &headers, false) {
            Ok(key) => key,
            Err(refusal) => return super::native_inference::refusal_response(None, &refusal),
        };
        if crate::storage::load_settings(&state.backend.state_dir).is_none_or(|s| s["mcp"]["enabled"] == false) {
            return super::direct::json_response(StatusCode::NOT_FOUND, json!({"error":"MCP disabled"}));
        }
        if method == Method::DELETE {
            return super::native_mcp_http::handle_mcp_delete(&state, &headers).await;
        }
        if method != Method::POST {
            return super::direct::json_response(StatusCode::METHOD_NOT_ALLOWED, json!({"error":"Use POST or DELETE"}));
        }
        {
            let scope = path
                .strip_prefix("/mcp/")
                .unwrap_or("")
                .trim_end_matches('/');
            let Some(scope) = super::native_socks_bridge::pct_decode(scope)
                .filter(|s| !s.contains('/') && !s.chars().any(char::is_control)) else {
                return super::direct::json_response(StatusCode::BAD_REQUEST, json!({"error":"Invalid MCP server path"}));
            };
            return super::native_mcp_http::handle_mcp_scoped_post(
                &state, &key, &headers, &scope, body,
            )
            .await;
        }
    }
    let mut client = None;
    if path.starts_with("/v1/") {
        let protocol = super::native_inference::Protocol::route(&path);
        // Only requests that reach a model use up the key's requests per minute.
        let count = method == Method::POST && (protocol.is_some()||matches!(path.as_str(),"/v1/agent/turns"|"/v1/freebuff/agent/turns"));
        match state
            .keys
            .authorize(&state.backend.state_dir, &headers, count)
        {
            Ok(key) => client = Some(key),
            Err(refusal) => return super::native_inference::refusal_response(protocol, &refusal),
        }
    }
    if let Some(key) = &client
        && method == Method::GET
        && path == "/v1/models"
    {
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
        if let Some(chains) = settings.get("chains").and_then(Value::as_array) {
            for c in chains {
                if c.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                    && let Some(name) = c.get("name").and_then(Value::as_str).filter(|s| !s.is_empty())
                {
                    rows.push(json!({ "id": name, "object": "model", "owned_by": "polygate-chain" }));
                }
            }
        }
        for m in state.models.all() {
            if m.state == super::model_registry::ModelState::Unavailable
                || !refs.contains(&m.provider_id.as_str())
            {
                continue;
            }
            if !key.may_use(&m.id, &m.upstream_id) {
                continue;
            }
            rows.push(m.openai_json());
        }
        return super::direct::json_response(
            StatusCode::OK,
            json!({ "object": "list", "data": rows }),
        );
    }
    if method == Method::POST && path == "/v1/messages/count_tokens" {
        return super::native_protocols::handle_count_tokens(body).await;
    }
    if let Some(key) = &client
        && method == Method::POST
        && let Some(protocol) = super::native_inference::Protocol::route(&path)
    {
        return super::native_inference::handle(&state, protocol, key.clone(), &headers, body).await;
    }
    let mut headers=headers;
    if matches!(path.as_str(),"/v1/deepai/usage"|"/v1/deepai/theos") && let Some(query)=parts.uri.query()
       && let Some(group)=url::form_urlencoded::parse(query.as_bytes()).find(|(k,_)|k=="group").and_then(|(_,v)|HeaderValue::from_str(&v).ok()){
        headers.insert("x-deepai-group",group);
    }
    let body = if let Some(key) = &client {
        match super::native_v1_ext::try_handle(&state, &method, &path, &headers, key, body).await {
            Ok(response) => return response,
            Err(body) => body,
        }
    } else {
        body
    };
    let body = match super::native_key_routes::try_handle(&state, &method, &path, body).await {
        Ok(response) => return response,
        Err(body) => body,
    };
    if let Some(resp) = super::native_admin_routes::try_handle(&state, &method, &path, body).await {
        return resp;
    }
    if method == Method::GET
        && target.assets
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

#[test]
fn tls_dashboard_rejects_plaintext_or_ambiguous_origins() {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "Example.test".parse().unwrap());
    for (origin, expected) in [("http://example.test", false), ("https://example.test/path", false),
        ("null", false), ("https://example.test", true)] {
        headers.insert(header::ORIGIN, origin.parse().unwrap());
        assert_eq!(is_same_origin(&headers, true), expected);
    }
    headers.append(header::ORIGIN, "https://example.test".parse().unwrap());
    assert!(!is_same_origin(&headers, true));
}
