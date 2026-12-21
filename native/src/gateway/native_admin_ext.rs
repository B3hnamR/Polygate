//! Secondary native Rust `/admin/*` endpoints for events, diagnostics, bulk account
//! import/export/delete, MCP upstream tool sync, HTTPS validation, proxy checks, and webhooks.
#![allow(dead_code)]
use super::account_store;
use super::native_https::{self, HttpsConfig};
use super::native_mcp_client;
use super::native_provider_import;
use super::native_server::StandaloneState;
use super::proxy_pool;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| {
            super::direct::json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "too_large" }),
            )
        })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": "bad_json" }))
    })
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn pool_for<'a>(
    state: &'a StandaloneState,
    provider: &str,
) -> Option<&'a super::pool_coordinator::PoolCoordinator> {
    match provider {
        "zai" => Some(&state.providers.zai.pool),
        "qwenwork" => Some(&state.providers.qwenwork.pool),
        "workbuddy" => Some(&state.providers.workbuddy.pool),
        "deepai" => Some(&state.providers.deepai.pool),
        "freebuff" => Some(&state.providers.freebuff.pool),
        _ => None,
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::GET, "/admin/events") => {
            let events = state.events.query(None, None, 200);
            let entries: Vec<Value> = events
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    json!({
                        "id": (events.len() - i) as u64,
                        "time": e.ts_ms,
                        "level": if e.level == "warning" { "warn" } else { &e.level },
                        "source": e.tag,
                        "message": e.message,
                    })
                })
                .collect();
            let total = entries.len();
            Some(ok_json(json!({
                "entries": entries,
                "events": events,
                "more": false,
                "levels": {},
                "sources": [],
                "total": total,
            })))
        }
        (&Method::POST, "/admin/events/clear") => {
            state.events.clear();
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/diagnostics") => Some(ok_json(state.events.diagnostics_summary(20))),
        (&Method::POST, "/admin/accounts/import") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let raw = val.get("raw").and_then(Value::as_str).unwrap_or("");
            let parsed = native_provider_import::parse_bulk_accounts(raw, provider);
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let mut imported = 0usize;
            for acct in &parsed.accounts {
                if account_store::upsert_account(&mut settings, provider, acct).is_ok() {
                    imported += 1;
                }
            }
            let snapshot_for_pool = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&snapshot_for_pool, provider, pool);
            }
            Some(ok_json(json!({
                "ok": true,
                "imported": imported,
                "skipped": parsed.skipped,
                "duplicates": parsed.duplicates,
            })))
        }
        (&Method::POST, "/admin/accounts/export") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            match account_store::export_accounts(&settings, provider) {
                Ok(out) => Some(account_store::no_store_json(StatusCode::OK, out)),
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/accounts/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = account_store::delete_account(&mut settings, provider, id) {
                return Some(bad_req(e));
            }
            let snapshot_for_pool = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&snapshot_for_pool, provider, pool);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/mcp/sync") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(url) = state.mcp.server_url(id) else {
                return Some(bad_req("missing_server_url"));
            };
            match native_mcp_client::sync_http_server_tools(
                &state.backend.client,
                &state.mcp,
                id,
                &url,
            )
            .await
            {
                Ok(count) => Some(ok_json(json!({ "ok": true, "tools": count }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/https/validate") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Ok(cfg) = serde_json::from_value::<HttpsConfig>(val) else {
                return Some(bad_req("invalid_https_config"));
            };
            match native_https::validate_https_config(&cfg) {
                Ok(()) => Some(ok_json(json!({ "ok": true }))),
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/proxy/check") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let url = val.get("url").and_then(Value::as_str).unwrap_or("");
            match proxy_pool::validate_proxy_url(url) {
                Ok(()) => Some(ok_json(json!({ "ok": true }))),
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/notify/test") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let body_url = val
                .get("webhookUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "••••••••");
            let saved_url = settings
                .get("notify")
                .and_then(|n| n.get("webhookUrl"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let url = body_url.unwrap_or(saved_url);
            if url.is_empty() {
                return Some(bad_req("Save a webhook URL first"));
            }
            match state
                .notifier
                .send_webhook(url, "test", "PolyGate test", "Native webhook OK", now_ms())
                .await
            {
                Ok(sent) => Some(ok_json(json!({ "ok": true, "sent": sent }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/discover") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider_id = val
                .get("providerId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let base_url = val.get("baseUrl").and_then(Value::as_str).unwrap_or("");
            let api_key = val.get("apiKey").and_then(Value::as_str);
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            if let Some(pid) = provider_id
                && !base_url.is_empty()
            {
                let route_id = val.get("routeId").and_then(Value::as_str).or_else(|| {
                    settings
                        .get("providers")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter()
                                .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
                                .and_then(|p| p.get("routeId").and_then(Value::as_str))
                        })
                });
                let exit = match super::native_exit_resolver::resolve_exit(
                    &settings,
                    route_id,
                    &state.proxies,
                    now_ms(),
                ) {
                    Ok((_, e)) => e,
                    Err(e) => return Some(bad_req(&e)),
                };
                let res = if pid == "kilo" {
                    super::native_catalog_sync::sync_kilo_models_via_exit(
                        &state.backend.client,
                        &exit,
                        &state.models,
                        base_url,
                        api_key,
                    )
                    .await
                } else {
                    super::native_catalog_sync::sync_openai_compat_models_via_exit(
                        &state.backend.client,
                        &exit,
                        &state.models,
                        pid,
                        base_url,
                        api_key,
                    )
                    .await
                };
                return Some(match res {
                    Ok(count) => ok_json(json!({ "ok": true, "models": count })),
                    Err(e) => bad_req(&e),
                });
            }
            let (count, errors) = super::native_catalog_sync::sync_from_settings(
                &state.backend.client,
                &state.providers,
                &state.models,
                &state.proxies,
                &settings,
                provider_id,
                now_ms(),
            )
            .await;
            let summary = if errors.is_empty() {
                format!("Discovered {count} models")
            } else {
                format!("Discovered {count} models ({})", errors.join("; "))
            };
            state.events.push(super::native_diagnostics::LogEvent {
                ts_ms: now_ms(),
                level: if errors.is_empty() { "info" } else { "warn" }.into(),
                tag: "catalog".into(),
                message: summary.clone(),
                status: None,
                provider: provider_id.map(str::to_owned),
            });
            Some(ok_json(json!({
                "ok": true,
                "models": count,
                "errors": errors,
                "summary": summary,
            })))
        }
        _ => super::native_agent_routes::try_handle(state, method, path, body).await,
    }
}
