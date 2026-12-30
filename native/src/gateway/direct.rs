//! Direct native Rust HTTP endpoints served without proxying to the Bun worker.
//! Handles `/v1/*` CORS preflights, bearer-authenticated `/admin/whoami`, and `/health` + `/healthz`.
use super::http::Backend;
use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use serde_json::json;
use subtle::ConstantTimeEq;

fn security_headers(headers: &mut HeaderMap) {
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

pub(super) fn json_response(status: StatusCode, body: serde_json::Value) -> Response {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    security_headers(headers);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

fn bearer_matches(headers: &HeaderMap, expected: &str) -> bool {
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

pub(super) fn attach_cors_headers(resp: &mut Response) {
    let out = resp.headers_mut();
    out.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    out.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "authorization, content-type, x-api-key, anthropic-version, anthropic-beta, x-session-id, x-session-affinity, x-zcode-affinity-scope, x-deepai-group, x-freebuff-workspace-id, mcp-session-id, mcp-protocol-version",
        ),
    );
    out.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    out.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static(
            "x-polygate-model, x-polygate-route, x-polygate-chain, x-polygate-skipped, retry-after, mcp-session-id",
        ),
    );
    out.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
}

pub(super) fn try_handle(
    backend: &Backend,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    if method == Method::OPTIONS
        && (path.starts_with("/v1/") || path == "/mcp" || path.starts_with("/mcp/"))
    {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NO_CONTENT;
        let out = response.headers_mut();
        out.insert(
            "x-content-type-options",
            HeaderValue::from_static("nosniff"),
        );
        out.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
        attach_cors_headers(&mut response);
        return Some(response);
    }
    if method == Method::GET
        && path == "/admin/whoami"
        && bearer_matches(headers, &backend.admin_token)
    {
        return Some(json_response(
            StatusCode::OK,
            json!({
                "authenticated": true,
                "mode": super::DASHBOARD_MODE,
                "passwordManagedByEnv": false,
            }),
        ));
    }
    if method == Method::GET
        && path == "/admin/version"
        && bearer_matches(headers, &backend.admin_token)
    {
        return Some(json_response(
            StatusCode::OK,
            json!({
                "version": env!("CARGO_PKG_VERSION"),
                "label": concat!("v",env!("CARGO_PKG_VERSION")),
            }),
        ));
    }
    if method == Method::GET
        && path == "/admin/settings/public"
        && bearer_matches(headers, &backend.admin_token)
        && let Some(raw) = crate::storage::load_settings(&backend.state_dir)
    {
        return Some(json_response(
            StatusCode::OK,
            super::admin_read::public_settings(&raw),
        ));
    }
    if method == Method::GET
        && let Some(field) = match path {
            "/admin/providers" => Some("providers"),
            "/admin/routes" => Some("routes"),
            "/admin/keys" => Some("keys"),
            _ => None,
        }
        && bearer_matches(headers, &backend.admin_token)
        && let Some(raw) = crate::storage::load_settings(&backend.state_dir)
    {
        let public = super::admin_read::public_settings(&raw);
        let value = public.get(field).cloned().unwrap_or_else(|| json!([]));
        return Some(json_response(StatusCode::OK, json!({ field: value })));
    }
    if method == Method::GET && matches!(path, "/health" | "/healthz") {
        let enabled = crate::storage::load_enabled(&backend.state_dir);
        return Some(json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "app": "Polygate",
                "version": env!("CARGO_PKG_VERSION"),
                "enabled": enabled,
                "uptime": backend.started.elapsed().as_secs(),
            }),
        ));
    }
    None
}

#[allow(dead_code)]
pub(super) fn is_direct_post(
    backend: &Backend,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> bool {
    method == Method::POST
        && matches!(
            path,
            "/admin/settings"
                | "/admin/checklist/ack"
                | "/admin/backup/export"
                | "/admin/backup/restore"
        )
        && bearer_matches(headers, &backend.admin_token)
}

#[allow(dead_code)]
pub(super) async fn handle_post(state: &super::native_server::StandaloneState, path: &str, body: Body) -> Response {
    let backend = &state.backend;
    let limit = if path == "/admin/backup/restore" {
        16 * 1024 * 1024
    } else {
        1024 * 1024
    };
    let Ok(bytes) = axum::body::to_bytes(body, limit).await else {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": { "message": "Request body too large", "type": "invalid_request_error" } }),
        );
    };
    match path {
        "/admin/settings" => super::admin_write::handle_settings(backend, &bytes),
        "/admin/checklist/ack" => super::admin_write::handle_checklist_ack(state, &bytes),
        "/admin/backup/export" => super::admin_write::handle_backup_export(backend, &bytes),
        "/admin/backup/restore" => super::admin_write::handle_backup_restore(backend, &bytes, true),
        _ => json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "Endpoint not found", "type": "invalid_request_error" } }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    async fn fixture_backend(token: &str) -> Backend {
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        Backend {
            address: "127.0.0.1:14318".into(),
            input_secret: "secret".into(),
            projection: "proj".into(),
            admin_token: token.into(),
            state_dir: PathBuf::from("nonexistent-fixture-dir"),
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        }
    }

    #[tokio::test]
    async fn reference_dispatch_rejects_an_untrusted_host_before_forwarding() {
        let backend = fixture_backend("test").await;
        let req = axum::http::Request::builder()
            .header("host", "untrusted.invalid")
            .body(Body::empty())
            .unwrap();
        let result = super::super::http::dispatch(axum::extract::State(backend), req).await;
        assert_eq!(result.unwrap_err(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn handles_cors_preflight_whoami_and_health_directly() {
        let backend = fixture_backend("tok-123").await;

        let cors = try_handle(
            &backend,
            &Method::OPTIONS,
            "/v1/chat/completions",
            &HeaderMap::new(),
        )
        .expect("CORS preflight handled");
        assert_eq!(cors.status(), StatusCode::NO_CONTENT);
        assert_eq!(cors.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(cors.headers()[header::ACCESS_CONTROL_MAX_AGE], "600");

        let mut auth = HeaderMap::new();
        auth.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok-123"),
        );
        let whoami = try_handle(&backend, &Method::GET, "/admin/whoami", &auth)
            .expect("bearer whoami handled");
        assert_eq!(whoami.status(), StatusCode::OK);
        let raw = axum::body::to_bytes(whoami.into_body(), 1024)
            .await
            .unwrap();
        let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(data["authenticated"], true);
        assert_eq!(data["mode"], super::super::DASHBOARD_MODE);

        // Unauthenticated whoami falls through to worker cookie check
        assert!(try_handle(&backend, &Method::GET, "/admin/whoami", &HeaderMap::new()).is_none());

        let health = try_handle(&backend, &Method::GET, "/health", &HeaderMap::new())
            .expect("health handled");
        assert_eq!(health.status(), StatusCode::OK);
        let raw = axum::body::to_bytes(health.into_body(), 1024)
            .await
            .unwrap();
        let data: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(data["ok"], true);
        assert_eq!(data["app"], "Polygate");
        assert_eq!(data["version"], env!("CARGO_PKG_VERSION"));
    }
}
