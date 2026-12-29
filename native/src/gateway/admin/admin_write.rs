//! Native Rust admin mutation handlers and `/readyz` probe for Bun-free Axum dispatch.
//! Reuses `backup_service` and atomic `storage::save_settings`/`snapshot_settings` so
//! core settings and backup operations no longer require the Bun worker.
#![allow(dead_code)]
use super::backup_service;
use super::http::Backend;
use axum::{http::StatusCode, response::Response};
use serde_json::{Map, Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

const BOOL_KEYS: &[&str] = &[
    "enabled",
    "fallback",
    "rotate",
    "autoProbe",
    "failover",
    "allowDirect",
    "cooldowns",
    "trimTools",
    "exhaustedFailover",
    "relayRecheck",
    "catalogDirect",
    "spreadDirect",
];

const BOUNDED_KEYS: &[(&str, u64, u64)] = &[
    ("maxConcurrent", 0, 64),
    ("maxQueue", 0, 512),
    ("timeoutMs", 1000, 600_000),
    ("retries", 0, 2),
    ("refreshMinutes", 5, 1440),
    ("warpProxyPort", 1024, 65535),
    ("queueWaitMs", 0, 120_000),
    ("relayRotations", 0, 10),
];

const STRATEGIES: &[&str] = &["single", "round_robin", "random", "fastest"];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn error_response(status: StatusCode, message: &str) -> Response {
    super::direct::json_response(
        status,
        json!({ "error": { "message": message, "type": "invalid_request_error" } }),
    )
}

fn parse_body(raw: &[u8]) -> Result<Map<String, Value>, Response> {
    let val: Value = serde_json::from_slice(raw)
        .map_err(|_| error_response(StatusCode::BAD_REQUEST, "Invalid JSON body"))?;
    val.as_object()
        .cloned()
        .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, "Expected a JSON object"))
}

pub(super) fn handle_readyz(backend: &Backend) -> Response {
    let Some(settings) = crate::storage::load_settings(&backend.state_dir) else {
        return super::direct::json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "status": "not_ready",
                "ready": false,
                "state": "attention",
                "enabled": false,
                "issues": [{ "code": "no_settings", "message": "Settings vault is unavailable", "page": "settings" }],
                "routes": 0,
            }),
        );
    };
    let enabled = settings
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let providers = settings
        .get("providers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                .count()
        })
        .unwrap_or(0);
    let now = now_ms() as f64;
    let routes = settings
        .get("routes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| {
                    r.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                        && r.get("cooldownUntil")
                            .and_then(Value::as_f64)
                            .is_none_or(|t| t < now)
                })
                .count()
        })
        .unwrap_or(0);
    let mut issues = Vec::new();
    if providers == 0 {
        issues.push(json!({
            "code": "no_provider",
            "message": "No enabled providers",
            "page": "providers"
        }));
    }
    let state = if !enabled {
        "paused"
    } else if !issues.is_empty() {
        "attention"
    } else {
        "ready"
    };
    let ready = state == "ready";
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    super::direct::json_response(
        status,
        json!({
            "status": if ready { "ready" } else { "not_ready" },
            "ready": ready,
            "state": state,
            "enabled": enabled,
            "providers": providers,
            "routes": routes,
            "issues": issues,
        }),
    )
}

pub(super) fn handle_settings(backend: &Backend, raw: &[u8]) -> Response {
    let body = match parse_body(raw) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(mut settings) = crate::storage::load_settings(&backend.state_dir) else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Settings unavailable");
    };
    let Some(target) = settings.as_object_mut() else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Corrupt settings");
    };
    let mut patch = Map::new();
    for key in BOOL_KEYS {
        if let Some(val) = body.get(*key) {
            let Some(b) = val.as_bool() else {
                return error_response(StatusCode::BAD_REQUEST, "Expected a boolean");
            };
            patch.insert((*key).to_owned(), Value::Bool(b));
        }
    }
    for (key, lo, hi) in BOUNDED_KEYS {
        if let Some(val) = body.get(*key) {
            let n=val.as_f64().or_else(||val.as_str()?.trim().parse().ok());
            let Some(n)=n.filter(|n|n.is_finite()&&*n>=*lo as f64&&*n<=*hi as f64) else{
                return error_response(StatusCode::BAD_REQUEST,&format!("Expected a number between {lo} and {hi}"));
            };
            patch.insert((*key).to_owned(),Value::from(n.floor() as u64));
        }
    }
    if let Some(val) = body.get("strategy") {
        let Some(s) = val.as_str() else {
            return error_response(StatusCode::BAD_REQUEST, "Unknown selection strategy");
        };
        if !STRATEGIES.contains(&s) {
            return error_response(StatusCode::BAD_REQUEST, "Unknown selection strategy");
        }
        patch.insert("strategy".into(), Value::String(s.to_owned()));
    }
    if let Some(val) = body.get("routeId") {
        let Some(route_id) = val.as_str() else {
            return error_response(StatusCode::BAD_REQUEST, "Select an enabled route");
        };
        let valid = target
            .get("routes")
            .and_then(Value::as_array)
            .is_some_and(|routes| {
                routes.iter().any(|r| {
                    r.get("id").and_then(Value::as_str) == Some(route_id)
                        && r.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                        && !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                })
            });
        if !valid {
            return error_response(StatusCode::BAD_REQUEST, "Select an enabled route");
        }
        let current = target
            .get("routeId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if matches!(route_id, "proxy-pool" | "psiphon" | "surfshark") && current != route_id {
            patch.insert("previousRouteId".into(), Value::String(current));
        }
        patch.insert("routeId".into(), Value::String(route_id.to_owned()));
        target.remove("managedChoice");
    }
    for (k, v) in patch {
        target.insert(k, v);
    }
    if crate::storage::save_settings(&backend.state_dir, settings).is_err() {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Failed to save settings");
    }
    super::direct::json_response(StatusCode::OK, json!({ "ok": true }))
}

pub(super) fn handle_checklist_ack(state: &super::native_server::StandaloneState, raw: &[u8]) -> Response {
    let backend = &state.backend;
    let body = match parse_body(raw) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(mut settings) = crate::storage::load_settings(&backend.state_dir) else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Settings unavailable");
    };
    let mut snapshot = settings.clone();
    state.keys.overlay(&mut snapshot);
    let Some(target) = settings.as_object_mut() else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Corrupt settings");
    };
    if body.get("clear").and_then(Value::as_bool) == Some(true) {
        target.remove("checklistAck");
    } else if let Some(id) = body.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let report = super::native_readiness::evaluate(&snapshot, &state.models.all(), now_ms(),
            state.backend.started.elapsed().as_secs() < 30, state.models.catalog_issues(&snapshot));
        let Some(item) = report["checklist"].as_array().and_then(|items| items.iter().find(|i| i["id"] == id)) else {
            return error_response(StatusCode::NOT_FOUND, "Unknown checklist item");
        };
        if item["severity"] != "warning" {
            return error_response(StatusCode::BAD_REQUEST, "Only warnings can be dismissed");
        }
        let detail = item["detail"].as_str().unwrap_or_default();
        let ack = target
            .entry("checklistAck")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(map) = ack.as_object_mut() {
            map.insert(id.to_owned(), Value::String(detail.to_owned()));
        }
    } else {
        return error_response(StatusCode::BAD_REQUEST, "Expected clear or id");
    }
    if crate::storage::save_settings(&backend.state_dir, settings).is_err() {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Failed to save settings");
    }
    super::direct::json_response(StatusCode::OK, json!({ "ok": true }))
}

pub(super) fn handle_backup_export(backend: &Backend, raw: &[u8]) -> Response {
    let body = match parse_body(raw) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let passphrase = body.get("passphrase").and_then(Value::as_str).unwrap_or("");
    let Some(settings) = crate::storage::load_settings(&backend.state_dir) else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Settings unavailable");
    };
    match backup_service::create_backup(&settings, passphrase, env!("CARGO_PKG_VERSION")) {
        Ok(out) => super::direct::json_response(StatusCode::OK, out),
        Err("passphrase_too_short") => error_response(
            StatusCode::BAD_REQUEST,
            "Passphrase must be at least 8 characters",
        ),
        Err(_) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "Failed to create backup"),
    }
}

pub(super) fn handle_backup_restore(backend: &Backend, raw: &[u8], manager: bool) -> Response {
    let body = match parse_body(raw) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    let passphrase = body.get("passphrase").and_then(Value::as_str).unwrap_or("");
    let mut restored = match backup_service::open_backup(content, passphrase) {
        Ok(v) => v,
        Err("passphrase_too_short") => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "Passphrase must be at least 8 characters",
            );
        }
        Err("bad_passphrase") => {
            return error_response(StatusCode::BAD_REQUEST, "Incorrect backup passphrase");
        }
        Err("duplicate_ids") => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "Backup contains duplicate identifiers",
            );
        }
        Err("unsupported_kdf") => {
            return error_response(StatusCode::BAD_REQUEST, "Unsupported backup format");
        }
        Err(_) => {
            return error_response(StatusCode::BAD_REQUEST, "Invalid backup file");
        }
    };
    let previous = crate::storage::load_settings(&backend.state_dir);
    let stamp = now_ms();
    let kept = format!("settings.vault.before-restore-{stamp}");
    if previous.is_some() && crate::storage::snapshot_settings(&backend.state_dir, stamp).is_err() {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to snapshot existing settings",
        );
    }
    super::backup_access::preserve_local(&mut restored, previous.as_ref().unwrap_or(&Value::Null), manager);
    if let Some(obj) = restored.as_object_mut() {
        let routes = obj
            .entry("routes")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = routes.as_array_mut() {
            arr.retain(|r| !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false));
            let has_direct = arr
                .iter()
                .any(|r| r.get("id").and_then(Value::as_str) == Some("direct"));
            if !has_direct {
                arr.insert(
                    0,
                    json!({
                        "id": "direct",
                        "name": "Direct connection",
                        "kind": "direct",
                        "enabled": true,
                    }),
                );
            }
        }
    }
    // Count only the keys that will survive the vault's retirement policy.
    crate::storage::clean_retired_settings(&mut restored);
    let providers = restored
        .get("providers")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let routes = restored
        .get("routes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let keys = restored
        .get("keys")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if crate::storage::save_settings(&backend.state_dir, restored).is_err() {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save restored settings",
        );
    }
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "providers": providers,
            "routes": routes,
            "keys": keys,
            "kept": kept,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    async fn setup_vault_backend(dir: &std::path::Path) -> Backend {
        let state_dir = dir.join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("vault.key"), [0x42u8; 32]).unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "admin": { "password": { "hash": "keep-me" } },
                "providers": [{ "id": "p1", "enabled": true, "kind": "compatible" }],
                "routes": [
                    { "id": "direct", "kind": "direct", "enabled": true },
                    { "id": "proxy-pool", "kind": "pool", "enabled": true },
                    { "id": "temp", "kind": "proxy", "enabled": true, "ephemeral": true }
                ],
                "keys": [{ "id": "k1", "value": "pg-test" }]
            }),
        )
        .unwrap();
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        Backend {
            address: "127.0.0.1:14318".into(),
            input_secret: "secret".into(),
            projection: "proj".into(),
            admin_token: "tok-admin".into(),
            state_dir,
            started: Instant::now(),
            db,
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        }
    }

    async fn body_json(resp: Response) -> Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn backup_restore_reports_only_retained_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = setup_vault_backend(tmp.path()).await;
        let mut legacy = crate::storage::load_settings(&backend.state_dir).unwrap();
        legacy["keys"] = json!([
            {"id":"client","name":"Polygate Agent","value":"pg-client"},
            {"id":"internal","agent":true,"value":"pg-old"}
        ]);
        legacy["defaultKeyId"] = json!("internal");
        let pass = "synthetic-passphrase";
        let backup = backup_service::create_backup(&legacy, pass, "2.0.0").unwrap();
        assert_eq!(backup["keys"], 2);
        let request = json!({"content": backup["content"], "passphrase": pass});
        let response = handle_backup_restore(&backend, &serde_json::to_vec(&request).unwrap(), true);
        assert_eq!(response.status(), StatusCode::OK);
        let result = body_json(response).await;
        let saved = crate::storage::load_settings(&backend.state_dir).unwrap();
        assert_eq!(saved["keys"], json!([legacy["keys"][0]]));
        assert_eq!(result["keys"], saved["keys"].as_array().unwrap().len());
        assert!(saved.get("defaultKeyId").is_none());
    }

    #[tokio::test]
    async fn readyz_settings_validation_and_backup_roundtrip_work_on_real_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = setup_vault_backend(tmp.path()).await;

        let ready = handle_readyz(&backend);
        assert_eq!(ready.status(), StatusCode::OK);
        let ready_json = body_json(ready).await;
        assert_eq!(ready_json["ready"], true);
        assert_eq!(ready_json["state"], "ready");

        // Reject ephemeral route selection without mutating settings.
        let bad = handle_settings(&backend, br#"{"routeId":"temp"}"#);
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        for body in [br#"{"retries":99}"#.as_slice(),br#"{"maxConcurrent":999}"#] {
            assert_eq!(handle_settings(&backend,body).status(),StatusCode::BAD_REQUEST);
        }
        // Update valid fields including switching to proxy-pool (records previousRouteId).
        let ok = handle_settings(
            &backend,
            br#"{"enabled":false,"maxConcurrent":64,"strategy":"fastest","routeId":"proxy-pool"}"#,
        );
        assert_eq!(ok.status(), StatusCode::OK);
        let saved = crate::storage::load_settings(&backend.state_dir).unwrap();
        assert_eq!(saved["enabled"], false);
        assert_eq!(saved["maxConcurrent"], 64);
        assert_eq!(saved["strategy"], "fastest");
        assert_eq!(saved["routeId"], "proxy-pool");
        assert_eq!(saved["previousRouteId"], "direct");

        // Export and restore backup while preserving local admin block and writing snapshot.
        let exported = handle_backup_export(&backend, br#"{"passphrase":"strong-passphrase"}"#);
        assert_eq!(exported.status(), StatusCode::OK);
        let exp_json = body_json(exported).await;
        let content = exp_json["content"].as_str().unwrap().to_owned();

        // Checklist acknowledgement needs a live model registry. See readiness_tests.

        let restore_req =
            serde_json::to_vec(&json!({ "content": content, "passphrase": "strong-passphrase" }))
                .unwrap();
        let restored = handle_backup_restore(&backend, &restore_req, true);
        assert_eq!(restored.status(), StatusCode::OK);
        let res_json = body_json(restored).await;
        assert_eq!(res_json["ok"], true);
        let kept = PathBuf::from(&backend.state_dir).join(res_json["kept"].as_str().unwrap());
        assert!(kept.is_file());
        let after = crate::storage::load_settings(&backend.state_dir).unwrap();
        assert_eq!(after["admin"]["password"]["hash"], "keep-me");
    }
}

#[cfg(test)]
#[path = "backup_restore_tests.rs"]
mod backup_restore_tests;
