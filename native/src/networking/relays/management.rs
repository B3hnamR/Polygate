//! Resolve platform ownership from the saved route, never from request overrides.
use crate::gateway::{native_relay_deploy::is_valid_name, route_edit};
use axum::http::StatusCode;
use serde_json::{Value, json};

pub(super) fn project(route: &Value) -> Option<(String, String)> {
    if route["kind"] != "relay" {
        return None;
    }
    let (platform, name) = if let Some(meta) = route.get("deployed").filter(|v| !v.is_null()) {
        (meta["platform"].as_str()?, meta["name"].as_str()?)
    } else {
        // Match the same legacy labels shown by relay-manage.tsx.
        let (prefix, name) = route["name"]
            .as_str()?
            .strip_suffix(')')?
            .split_once(" (")?;
        let (brand, region) = prefix.split_once(" relay")?;
        if !region.is_empty() {
            let code = region.strip_prefix(' ')?.as_bytes();
            if code.len() != 4
                || !code[..3].iter().all(u8::is_ascii_lowercase)
                || !code[3].is_ascii_digit()
            {
                return None;
            }
        }
        let platform = match brand {
            "Vercel" => "vercel",
            "Cloudflare" => "cloudflare",
            "Netlify" => "netlify",
            "Deno Deploy" => "deno",
            _ => return None,
        };
        (platform, name)
    };
    (matches!(platform, "vercel" | "cloudflare" | "netlify" | "deno") && is_valid_name(name))
        .then(|| (platform.to_owned(), name.to_owned()))
}

pub(super) fn account(
    settings: &Value,
    route: &Value,
    body: &Value,
    platform: &str,
) -> Result<Option<String>, (StatusCode, Value)> {
    if !matches!(platform, "cloudflare" | "deno") {
        return Ok(None);
    }
    let normalize = |raw: &str| {
        let id = raw.trim().to_ascii_lowercase();
        if platform == "deno" {
            id.trim_start_matches("https://")
                .trim_start_matches("http://")
                .split('/')
                .next()
                .unwrap_or("")
                .trim_end_matches(".deno.net")
                .to_owned()
        } else {
            id
        }
    };
    let saved = if body["useSaved"] == true {
        settings["deployAccounts"][platform].as_str()
    } else {
        None
    };
    let mut resolved = None;
    for raw in [
        route.pointer("/deployed/account").and_then(Value::as_str),
        saved,
        body["accountId"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.trim().is_empty())
    {
        let id = normalize(raw);
        if resolved.as_ref().is_some_and(|expected| expected != &id) {
            return Err((
                StatusCode::CONFLICT,
                json!({"ok":false,"error":"wrong_account","detail":"Use the account that owns this relay."}),
            ));
        }
        resolved = Some(id);
    }
    Ok(resolved)
}

pub(super) fn remove(settings: &mut Value, route: &Value) -> Result<(), (StatusCode, String)> {
    let id = route["id"].as_str().unwrap_or("");
    let current = settings["routes"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == id));
    if current.is_none_or(|r| {
        ["deployed", "name", "url", "token", "kind"]
            .iter()
            .any(|k| r[*k] != route[*k])
    }) {
        return Err((
            StatusCode::CONFLICT,
            "Relay changed while removing it. Refresh the route list.".into(),
        ));
    }
    if settings["routeId"] == id {
        return Err((
            StatusCode::CONFLICT,
            "Select another exit before removing this relay.".into(),
        ));
    }
    route_edit::change(settings, "/admin/routes/delete", &json!({"id":id})).map(|_| ())
}
