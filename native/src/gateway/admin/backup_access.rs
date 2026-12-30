//! Headless dashboard sessions confirm sensitive operations with the current
//! password. A manager bearer token is supplied directly on each request.
use super::{client_address, dashboard_auth, direct, native_server::StandaloneState};
use axum::{
    http::{header, StatusCode},
    response::Response,
};
use serde_json::{json, Value};

pub(super) fn confirm(state: &StandaloneState, raw: &[u8], now: u64) -> Result<(), Box<Response>> {
    let deny = |status, message: &str| {
        Box::new(direct::json_response(
            status,
            json!({"error":{"message":message}}),
        ))
    };
    let body: Value = serde_json::from_slice(raw)
        .map_err(|_| deny(StatusCode::BAD_REQUEST, "Invalid request body"))?;
    let password = body
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let ip = client_address::current();
    let mut gate = state
        .login_gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let wait = gate.retry_after_secs(&ip, now);
    if wait > 0 {
        let mut reply = deny(StatusCode::TOO_MANY_REQUESTS, "Too many sign-in attempts");
        reply.headers_mut().insert(header::RETRY_AFTER, wait.into());
        return Err(reply);
    }
    let settings = crate::storage::load_settings(&state.backend.state_dir).ok_or_else(|| {
        deny(
            StatusCode::SERVICE_UNAVAILABLE,
            "Cannot open local settings",
        )
    })?;
    if !dashboard_auth::verify_admin_credentials(&settings, password, &state.backend.admin_token) {
        if !password.is_empty() {
            gate.fail(&ip, now);
        }
        return Err(deny(
            StatusCode::FORBIDDEN,
            "Confirm your dashboard password to export or restore a backup",
        ));
    }
    gate.clear(&ip);
    Ok(())
}

pub(super) fn preserve_local(next: &mut Value, current: &Value, manager: bool) {
    // Always retain local login and listener configuration, including absence.
    for field in ["admin", "https"] {
        keep(next, current, field);
    }
    if manager {
        return;
    }
    // Imported profiles cannot choose local tunnel executables, even when
    // an older backup omitted the entire section.
    for section in ["warp", "tor", "lantern"] {
        if current[section].get("helperPath").is_some() && !next[section].is_object() {
            next[section] = json!({});
        }
        if let Some(target) = next.get_mut(section) {
            keep(target, &current[section], "helperPath");
        }
    }
    for (path, fields) in [
        ("/deepai", &["proofHelper", "proofMode"][..]),
        ("/freebuff", &["deviceWorker"][..]),
        ("/freebuff/workspace", &["pendingPath"][..]),
        ("/zai/generator", &["pythonExe", "zcodeautoDir"][..]),
    ] {
        if let Some(obj) = next.pointer_mut(path) {
            for field in fields {
                keep(obj, current.pointer(path).unwrap_or(&Value::Null), field);
            }
        }
    }
    let local: Vec<_> = current
        .pointer("/mcp/servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|s| s["transport"] == "stdio")
        .cloned()
        .collect();
    if next.get("mcp").is_none() && local.is_empty() {
        return;
    }
    if !next["mcp"].is_object() {
        next["mcp"] = json!({});
    }
    let mut servers: Vec<_> = next["mcp"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| matches!(s["transport"].as_str(), Some("http" | "sse")))
        .filter(|s| {
            !local
                .iter()
                .any(|l| l["id"] == s["id"] || l["name"] == s["name"])
        })
        .cloned()
        .collect();
    for server in &mut servers {
        if let Some(obj) = server.as_object_mut() {
            for field in ["command", "args", "env", "cwd"] {
                obj.remove(field);
            }
        }
    }
    servers.extend(local);
    next["mcp"]["servers"] = json!(servers);
}

fn keep(next: &mut Value, current: &Value, field: &str) {
    if let Some(obj) = next.as_object_mut() {
        if let Some(old) = current.get(field) {
            obj.insert(field.into(), old.clone());
        } else {
            obj.remove(field);
        }
    }
}

#[test]
fn remote_backup_preserves_only_local_tunnel_binaries() {
    for section in ["warp", "tor", "lantern"] {
        let local = json!({(section):{"helperPath":"local","enabled":true}});
        let mut next = json!({});
        preserve_local(&mut next, &local, false);
        assert_eq!(next[section], json!({"helperPath":"local"}));
        next[section] = json!({"helperPath":"foreign","enabled":false});
        preserve_local(&mut next, &local, false);
        assert_eq!(next[section], json!({"helperPath":"local","enabled":false}));
        preserve_local(&mut next, &json!({}), false);
        assert!(next[section].get("helperPath").is_none());
    }
}
