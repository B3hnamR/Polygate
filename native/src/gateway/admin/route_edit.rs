//! Validate a route edit against the same settings snapshot that will be saved.
use super::{admin_crud, admin_read, direct};
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::Path;

type Refusal = (StatusCode, String);

fn invalid(code: &str) -> Refusal {
    (StatusCode::BAD_REQUEST, code.into())
}

pub(super) fn sole_users(settings: &Value, id: &str) -> Vec<String> {
    let routes = settings["routes"].as_array().into_iter().flatten();
    let mut users = Vec::new();
    for p in settings["providers"].as_array().into_iter().flatten() {
        let pins = &p["routes"];
        let depends = if let Some(ids) = pins["ids"].as_array().filter(|a| !a.is_empty()) {
            ids.iter().any(|v| v == id)
                && !ids.iter().any(|other| {
                    other != id
                        && !pins["paused"].as_array().is_some_and(|a| a.contains(other))
                        && routes.clone().any(|r| {
                            r["id"] == *other
                                && r["enabled"] != false
                                && r["ephemeral"] != true
                                && r["paused"] != true
                        })
                })
        } else {
            p["routeId"] == id
        };
        if depends {
            users.push(
                p["name"]
                    .as_str()
                    .or_else(|| p["id"].as_str())
                    .unwrap_or("a provider")
                    .to_owned(),
            );
        }
    }
    users
}

pub(super) fn change(settings: &mut Value, path: &str, v: &Value) -> Result<Value, Refusal> {
    let id = v["id"].as_str().unwrap_or("");
    let existing = settings["routes"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == id));
    let deleting = path.ends_with("/delete");
    let toggle = path.ends_with("/toggle");
    let editing = path == "/admin/routes";
    if !editing && (id.is_empty() || existing.is_none()) {
        return Err((StatusCode::NOT_FOUND, "Route not found".into()));
    }
    if (toggle || (editing && v.get("enabled").is_some())) && !v["enabled"].is_boolean() {
        return Err(invalid("Expected a boolean"));
    }
    if toggle && existing.is_some_and(|r| r["ephemeral"] == true) {
        return Err((
            StatusCode::CONFLICT,
            "This exit belongs to a running signup.".into(),
        ));
    }
    let disabling = (toggle || editing) && v["enabled"] == false && existing.is_some();
    if disabling || deleting {
        let conflict = |msg: &str| (StatusCode::CONFLICT, msg.to_owned());
        if disabling && settings["routeId"].as_str().unwrap_or("direct") == id {
            return Err(conflict("Select another route before disabling this one."));
        }
        let users = sole_users(settings, id);
        if !users.is_empty() {
            return Err(conflict(&format!(
                "This is the only route chosen for {}. Add another route to that provider first.",
                users.join(", ")
            )));
        }
        if disabling
            && id == "direct"
            && !settings["routes"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|r| r["id"] != "direct" && r["enabled"] == true && r["ephemeral"] != true)
        {
            return Err(conflict("Turn on another route before disabling Direct."));
        }
        if deleting
            && settings
                .pointer("/mcp/servers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|s| s["transport"] != "stdio" && s["routeId"] == id)
        {
            return Err(conflict(
                "Select another route for the MCP servers using this one before deleting it.",
            ));
        }
    }
    if editing {
        let mut input = v.as_object().ok_or_else(|| invalid("bad_json"))?.clone();
        if let Some(submitted) = input.get("url").and_then(Value::as_str) {
            // Only reuse the saved URL when this route's exact public projection
            // was echoed. Never transplant credentials into an edited address.
            let previous = existing.and_then(|r| r["url"].as_str());
            if previous.is_some_and(|raw| admin_read::mask_url(raw) == submitted) {
                input.remove("url");
            } else if let Ok(url) = url::Url::parse(submitted.trim())
                && ((url.username() == "redacted" && url.password() == Some("redacted"))
                    || url.query_pairs().any(|(_, v)| v == admin_crud::MASK))
            {
                return Err(invalid(
                    "Enter the credentials again for the changed route address.",
                ));
            }
        }
        let route = admin_crud::upsert_route(settings, &input).map_err(invalid)?;
        return Ok(json!({"ok":true,"id":route["id"],"route":admin_read::public_route(&route)}));
    }
    if deleting {
        admin_crud::delete_route(settings, id).map_err(invalid)?;
    } else {
        let route = settings["routes"]
            .as_array_mut()
            .and_then(|a| a.iter_mut().find(|r| r["id"] == id))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| invalid("not_found"))?;
        if toggle {
            route.insert("enabled".into(), v["enabled"].clone());
        }
        if !disabling {
            route.remove("cooldownUntil");
            route.insert("failures".into(), json!(0));
            route.insert("opened".into(), json!(0));
            if !toggle {
                route.remove("exhaustedUntil");
                route.insert("status".into(), json!("healthy"));
            }
        }
    }
    Ok(json!({"ok":true}))
}

pub(super) fn save(root: &Path, path: &str, body: &Value) -> Response {
    match crate::storage::update_settings(root, |settings| change(settings, path, body)) {
        Ok(Ok(reply)) => direct::json_response(StatusCode::OK, reply),
        Ok(Err((status, message))) if status == StatusCode::BAD_REQUEST => {
            direct::json_response(status, json!({"error":message}))
        }
        Ok(Err((status, message))) => {
            direct::json_response(status, json!({"error":{"message":message}}))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            direct::json_response(StatusCode::BAD_REQUEST, json!({"error":"no_settings"}))
        }
        Err(_) => direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"save_failed"}),
        ),
    }
}

#[cfg(test)]
#[path = "route_edit_tests.rs"]
mod tests;
