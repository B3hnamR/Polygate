//! Native Z.ai ZCode desktop credential importer and Doctor environment repair check.
//! Never touches personal profiles unless explicitly requested at runtime; tests use tempdirs.
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn doctor_repair(state: &StandaloneState, val: &Value) -> Response {
    let action = val.get("action").and_then(Value::as_str).unwrap_or("all");
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let python =
        super::native_zai_generator::resolve_python_exe(&state.backend.state_dir, &settings);
    let gen_dir = super::native_zai_generator::find_generator_dir(&settings);
    let ok = python.is_some() && gen_dir.is_some();
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": ok,
            "running": false,
            "action": action,
            "pythonExe": python.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "generatorDir": gen_dir.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "error": if ok { "" } else { "Install Python 3 and verify resources/generator/main.py" },
        }),
    )
}

pub fn default_zcode_credentials_path() -> PathBuf {
    std::env::var_os("ZCODE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("ZCode"))
            } else {
                std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config").join("ZCode"))
            }
        })
        .unwrap_or_default()
        .join("v2")
        .join("credentials.json")
}

pub fn import_app(state: &StandaloneState, val: &Value) -> Response {
    let path = val
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_zcode_credentials_path);
    if !path.is_file() {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "ZCode desktop credentials were not found on this machine. Open ZCode and sign in, or use Login with ZCode." }),
        );
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Could not read ZCode credentials file" }),
        );
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON in ZCode credentials file" }),
        );
    };
    let mut imported = 0usize;
    if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
        let list: Vec<Value> = doc
            .as_array()
            .cloned()
            .or_else(|| doc.get("accounts").and_then(Value::as_array).cloned())
            .unwrap_or_else(|| vec![doc]);
        for entry in list {
            let token = entry
                .get("access_token")
                .or_else(|| entry.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if token.is_empty() {
                continue;
            }
            let id = entry
                .get("account_id")
                .or_else(|| entry.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let mut acct = serde_json::Map::new();
            acct.insert("id".into(), json!(id));
            acct.insert("token".into(), json!(token));
            acct.insert("enabled".into(), json!(true));
            if let Some(e) = entry.get("email").and_then(Value::as_str) {
                acct.insert("email".into(), json!(e));
            }
            if account_store::upsert_account(&mut settings, "zai", &acct).is_ok() {
                imported += 1;
            }
        }
        account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
        let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
    }
    if imported == 0 {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "No ZCode coding-plan accounts were found in the local credentials file." }),
        );
    }
    super::direct::json_response(StatusCode::OK, json!({ "ok": true, "imported": imported }))
}
