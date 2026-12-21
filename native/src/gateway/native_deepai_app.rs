//! Shared DeepAI desktop credential discovery (`app-status` and `import-app`).
//! Matches `backend/providers/deepai/auth.ts` (`$T3CODE_HOME`, `$DEEPAI_CODE_HOME`, `~/.deepai-code`).
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn find_deepai_credentials(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p);
    } else {
        for var in ["T3CODE_HOME", "DEEPAI_CODE_HOME"] {
            if let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                let b = PathBuf::from(base);
                for sub in [".", "userdata/secrets", "secrets", "dev"] {
                    candidates.push(b.join(sub).join("deepai-account.bin"));
                }
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let b = PathBuf::from(home).join(".deepai-code");
            for sub in [".", "userdata/secrets", "secrets", "dev"] {
                candidates.push(b.join(sub).join("deepai-account.bin"));
            }
        }
        if let Some(app) = std::env::var_os("APPDATA") {
            candidates.push(
                PathBuf::from(app)
                    .join("DeepAI Code")
                    .join("deepai-account.bin"),
            );
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn app_status(state: &StandaloneState) -> Response {
    let hit = find_deepai_credentials(None);
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "found": hit.is_some(),
            "path": hit.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "accounts": state.providers.deepai.pool.total_count(),
        }),
    )
}

pub fn import_app(state: &StandaloneState, val: &Value) -> Response {
    let explicit = val
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let Some(file) = find_deepai_credentials(explicit) else {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "DeepAI desktop credentials were not found on this machine." }),
        );
    };
    let Ok(raw) = std::fs::read_to_string(&file) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Could not read DeepAI credentials file" }),
        );
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON in DeepAI credentials file" }),
        );
    };
    let api_key = doc
        .get("api_key")
        .or_else(|| doc.get("apiKey"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if api_key.is_empty() {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "No DeepAI API key found in credentials file" }),
        );
    }
    let name = doc
        .get("username")
        .or_else(|| doc.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("DeepAI");
    let is_pro = doc
        .get("is_pro")
        .or_else(|| doc.get("isPro"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "no_settings" }),
        );
    };
    let existing_id = settings
        .get("deepai")
        .and_then(|d| d.get("accounts"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|a| a.get("apiKey").and_then(Value::as_str) == Some(api_key))
                .and_then(|a| a.get("id").and_then(Value::as_str))
                .map(str::to_owned)
        });
    let mut acct = serde_json::Map::new();
    acct.insert(
        "id".into(),
        json!(existing_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())),
    );
    acct.insert("name".into(), json!(name));
    acct.insert("apiKey".into(), json!(api_key));
    acct.insert("isPro".into(), json!(is_pro));
    acct.insert("enabled".into(), json!(true));
    if let Err(e) = account_store::upsert_account(&mut settings, "deepai", &acct) {
        return super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
    }
    let snap = settings.clone();
    if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "imported": true,
            "path": file.to_string_lossy(),
        }),
    )
}

/// Probes one or all enabled DeepAI accounts against `GET /theos` through the configured exit.
pub async fn probe_accounts(
    state: &StandaloneState,
    target_id: Option<&str>,
    now: u64,
) -> Response {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base = settings
        .pointer("/deepai/baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("https://api.deepai.org")
        .trim_end_matches('/')
        .replace("https://api2.deepai.org", "https://api.deepai.org");
    let route_id = settings.pointer("/deepai/routeId").and_then(Value::as_str);
    let exit = super::native_exit_resolver::resolve_exit(&settings, route_id, &state.proxies, now)
        .map(|(_, e)| e)
        .unwrap_or(super::compatible_exit::Exit::Direct {});
    let mut probed = 0usize;
    let mut ok_count = 0usize;
    let mut failed = 0usize;
    if let Some(arr) = settings
        .get_mut("deepai")
        .and_then(|d| d.get_mut("accounts"))
        .and_then(Value::as_array_mut)
    {
        for acct in arr.iter_mut() {
            let id = acct.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let enabled = acct.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled || target_id.is_some_and(|t| t != id) {
                continue;
            }
            let key = acct.get("apiKey").and_then(Value::as_str).unwrap_or("").to_owned();
            if key.is_empty() {
                continue;
            }
            probed += 1;
            let Ok(req) = super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &format!("{base}/theos"),
            ) else {
                failed += 1;
                continue;
            };
            match req
                .header("api-key", &key)
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    ok_count += 1;
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkInAt".into(), json!(now));
                        obj.insert("status".into(), json!("ok"));
                        obj.remove("lastError");
                    }
                }
                Ok(resp) => {
                    failed += 1;
                    let st = resp.status().as_u16();
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkInAt".into(), json!(now));
                        obj.insert(
                            "status".into(),
                            json!(if st == 401 || st == 403 { "blocked" } else { "error" }),
                        );
                        obj.insert("lastError".into(), json!(format!("HTTP {st}")));
                    }
                }
                Err(e) => {
                    failed += 1;
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkInAt".into(), json!(now));
                        obj.insert("status".into(), json!("error"));
                        obj.insert("lastError".into(), json!(e.to_string()));
                    }
                }
            }
        }
    }
    if probed > 0 {
        let snap = settings.clone();
        if crate::storage::save_settings(&state.backend.state_dir, settings).is_ok() {
            account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
        }
    }
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": failed == 0,
            "probed": probed,
            "succeeded": ok_count,
            "failed": failed,
            "ready": state.providers.deepai.pool.ready_count(now),
            "total": state.providers.deepai.pool.total_count(),
        }),
    )
}
