//! Native Rust CRUD operations for providers, routes, and client API keys.
//! Preserves masked secrets (`••••••••`) on edit and protects ephemeral/active routes.
#![allow(dead_code)]
use serde_json::{Map, Value, json};

#[path = "../../dashboard/provider_prefix.rs"]
mod provider_prefix;

pub(super) const MASK: &str = "••••••••";

fn is_masked_or_empty(v: Option<&Value>) -> bool {
    match v.and_then(Value::as_str) {
        None | Some("") | Some(MASK) => true,
        Some(_) => false,
    }
}

fn ensure_array<'a>(
    settings: &'a mut Value,
    key: &str,
) -> Result<&'a mut Vec<Value>, &'static str> {
    let obj = settings.as_object_mut().ok_or("invalid_settings")?;
    let entry = obj.entry(key).or_insert_with(|| Value::Array(Vec::new()));
    entry.as_array_mut().ok_or("invalid_settings")
}

pub(super) fn same_server(a: Option<&str>, b: Option<&str>) -> bool {
    let parse = |raw: Option<&str>| -> Option<(String, String, Option<u16>)> {
        let s = raw?.trim();
        if s.is_empty() {
            return None;
        }
        let u = url::Url::parse(s).ok()?;
        Some((
            u.scheme().to_ascii_lowercase(),
            u.host_str()?.to_ascii_lowercase(),
            u.port_or_known_default(),
        ))
    };
    matches!((parse(a), parse(b)), (Some(x), Some(y)) if x == y)
}

fn is_local_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw.trim()) else {
        return false;
    };
    matches!(
        u.host_str(),
        Some("localhost" | "127.0.0.1" | "::1" | "[::1]")
    )
}

fn normalize_provider_routes(obj: &mut Map<String, Value>) {
    let custom = matches!(obj.get("kind").and_then(Value::as_str), Some("openai" | "opencode"));
    if custom && let Some(Value::Object(routes)) = obj.get_mut("routes") {
        routes.entry("spread").or_insert(json!(false));
        routes.insert("backups".into(), json!(false));
    }
    // A pause belongs to this provider's saved list, never a future route.
    if let Some(Value::Object(routes)) = obj.get_mut("routes") {
        let ids = routes.get("ids").and_then(Value::as_array).cloned().unwrap_or_default();
        if let Some(Value::Array(paused)) = routes.get_mut("paused") {
            paused.retain(|id| ids.contains(id));
        }
    }
    match obj.get("routes").cloned() {
        Some(Value::Null) => {
            obj.remove("routes");
            if custom { obj.insert("routeId".into(), json!("")); } else { obj.remove("routeId"); }
        }
        Some(Value::Object(rmap)) => {
            let first = rmap.get("ids").and_then(Value::as_array).and_then(|arr| {
                arr.iter()
                    .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
            });
            if let Some(first_id) = first {
                obj.insert("routeId".into(), Value::String(first_id.to_owned()));
            } else if rmap.contains_key("ids") {
                obj.remove("routes");
                if custom { obj.insert("routeId".into(), json!("")); } else { obj.remove("routeId"); }
            }
        }
        _ => {}
    }
}

pub(super) fn address(raw: &Value, proxy: bool) -> Result<(), &'static str> {
    let url = raw
        .as_str()
        .and_then(|v| url::Url::parse(v.trim()).ok())
        .ok_or("Enter a valid server address including its protocol.")?;
    if url.host_str().is_none()
        || !(matches!(url.scheme(), "http" | "https")
            || proxy && matches!(url.scheme(), "socks4" | "socks5"))
    {
        return Err("Unsupported server address or protocol.");
    }
    Ok(())
}

fn normalize_openai_selection(provider: &mut Map<String, Value>) {
    if provider.get("kind").and_then(Value::as_str) == Some("openai")
        && provider.get("selected").and_then(Value::as_array).is_some_and(Vec::is_empty)
    {
        provider.remove("selected");
    }
}

pub fn upsert_provider(
    settings: &mut Value,
    input: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let generated_id;
    let id = match input
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(s) => s,
        None if matches!(input.get("kind").and_then(Value::as_str), Some("openai" | "opencode")) => {
            let ids: Vec<_> = settings["providers"].as_array().into_iter().flatten()
                .filter_map(|p| p["id"].as_str().map(str::to_owned)).collect();
            let text = |field: &str| input.get(field).and_then(Value::as_str).unwrap_or_default();
            let result = provider_prefix::check_prefix(text("idPrefix"), text("name"), &ids);
            let base = result["prefix"].as_str().ok_or("Invalid or already used model prefix. Choose another.")?;
            generated_id = if result["needs_suffix"] == true {
                loop {
                    let candidate = format!("{base}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
                    if !ids.contains(&candidate) { break candidate; }
                }
            } else {
                base.to_owned()
            };
            &generated_id
        }
        None => {
            let prefix_src = input
                .get("idPrefix")
                .or_else(|| input.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("custom");
            let slug: String = prefix_src
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
                .trim_matches('-')
                .chars()
                .take(20)
                .collect();
            let base = if slug.is_empty() { "custom" } else { &slug };
            let short = &uuid::Uuid::new_v4().simple().to_string()[..6];
            generated_id = format!("{base}-{short}");
            &generated_id
        }
    };
    let old = settings["providers"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == id));
    let kind = input
        .get("kind")
        .or_else(|| old?.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(
        kind,
        "free"
            | "openai"
            | "opencode"
            | "kilo"
            | "zai"
            | "deepai"
            | "workbuddy"
            | "qwenwork"
            | "freebuff"
    ) {
        return Err("Unknown provider type.");
    }
    if old.is_some_and(|p| p["kind"] != kind) {
        return Err("Provider type cannot be changed. Add a new provider.");
    }
    if old.is_none()
        && matches!(
            kind,
            "zai" | "deepai" | "workbuddy" | "qwenwork" | "freebuff"
        )
    {
        return Err("Enable the built-in provider to manage its accounts.");
    }
    if old.is_none()
        && matches!(kind, "free" | "kilo")
        && settings["providers"]
            .as_array()
            .is_some_and(|a| a.iter().any(|p| p["kind"] == kind))
    {
        return Err("This built-in provider already exists.");
    }
    if let Some(raw) = input.get("baseUrl").or_else(|| old?.get("baseUrl")) {
        if raw != "" || matches!(kind, "openai" | "opencode") {
            address(raw, false)?;
        }
    } else if matches!(kind, "openai" | "opencode") {
        return Err("Enter the provider server address.");
    }
    if input
        .get("autoCheckMinutes")
        .is_some_and(|v| !matches!(v.as_u64(), Some(0 | 60 | 360 | 1440)))
    {
        return Err("Choose a model check interval from the list.");
    }
    let validate_pin = |id: &str| -> Result<(), &'static str> {
        let route = settings["routes"].as_array().and_then(|a| a.iter().find(|r| r["id"] == id && r["ephemeral"] != true))
            .ok_or("Unknown route. Choose a route on the Providers page.")?;
        if !super::native_route_plan::carries(route,kind){
            return Err("This route cannot carry that provider. Choose another route.");
        }
        Ok(())
    };
    if !input.contains_key("routes") && let Some(pin) = input.get("routeId") {
        let pin=pin.as_str().ok_or("Invalid route ID.")?;
        if !pin.is_empty(){validate_pin(pin)?;}
    }
    // Do not turn malformed pins into an empty list (follow global).
    if let Some(routes) = input.get("routes").filter(|r| !r.is_null()) {
        let ids = routes["ids"].as_array().ok_or("Expected a route list.")?;
        for id in ids {
            let id = id.as_str().filter(|v| !v.is_empty()).ok_or("Invalid route ID.")?;
            validate_pin(id)?;
        }
    }
    let list = ensure_array(settings, "providers")?;
    if let Some(pos) = list
        .iter()
        .position(|p| p.get("id").and_then(Value::as_str) == Some(id))
    {
        let mut next = list[pos].as_object().cloned().unwrap_or_default();
        let old_url = next
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let new_url = input.get("baseUrl").and_then(Value::as_str);
        let url_changed = new_url.is_some() && !same_server(new_url, old_url.as_deref());
        if url_changed && (input.get("apiKey").and_then(Value::as_str) == Some(MASK)
            || (!input.contains_key("apiKey") && !is_masked_or_empty(next.get("apiKey"))))
        {
            return Err("Enter the API key again for the new server.");
        }
        for (k, v) in input {
            if k == "apiKey" && v.as_str() == Some(MASK) {
                continue;
            }
            next.insert(k.clone(), v.clone());
        }
        next.insert("id".into(), Value::String(id.to_owned()));
        if input.contains_key("routes") {
            normalize_provider_routes(&mut next);
        }
        normalize_openai_selection(&mut next);
        let saved = Value::Object(next);
        list[pos] = saved.clone();
        return Ok(saved);
    }
    let mut created = input.clone();
    if !created
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return Err("missing_kind");
    }
    created.insert("id".into(), Value::String(id.to_owned()));
    if is_masked_or_empty(created.get("apiKey")) {
        created.insert("apiKey".into(), Value::String(String::new()));
    }
    normalize_provider_routes(&mut created);
    normalize_openai_selection(&mut created);
    created.entry("enabled").or_insert(Value::Bool(true));
    let saved = Value::Object(created);
    list.push(saved.clone());
    Ok(saved)
}

pub fn delete_provider(settings: &mut Value, id: &str) -> Result<(), &'static str> {
    if matches!(
        id,
        "opencode"
            | "kilo"
            | "zai"
            | "deepai"
            | "nexamodel"
            | "freebuff"
            | "workbuddy"
            | "qwenwork"
    ) {
        return Err("This built-in provider cannot be deleted. Disable it instead.");
    }
    let list = ensure_array(settings, "providers")?;
    let before = list.len();
    list.retain(|p| p.get("id").and_then(Value::as_str) != Some(id));
    if list.len() == before {
        return Err("not_found");
    }
    Ok(())
}

pub fn upsert_route(
    settings: &mut Value,
    input: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let generated_id;
    let id = match input
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(s) => s,
        None => {
            generated_id = format!("r-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            &generated_id
        }
    };
    let old = settings["routes"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == id));
    if old.is_some_and(|r| r["ephemeral"] == true) {
        return Err("ephemeral_route");
    }
    let kind = input
        .get("kind")
        .or_else(|| old?.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(kind, "proxy" | "relay" | "warp") {
        return Err("Choose proxy, relay or WARP.");
    }
    if old.is_some_and(|r| r["kind"] != kind) {
        return Err("Route type cannot be changed. Add a new route.");
    }
    if let Some(v) = input.get("url").or_else(|| old?.get("url")) {
        if kind != "warp" || v != "" {
            address(v, kind != "relay")?;
        }
    } else if kind != "warp" {
        return Err("Enter the route address.");
    }
    if kind == "relay"
        && let Some(u) = input.get("url").and_then(Value::as_str)
        && u.trim().to_ascii_lowercase().starts_with("http://")
        && !is_local_url(u)
    {
        return Err("Use HTTPS for remote relays to protect the access token.");
    }
    let list = ensure_array(settings, "routes")?;
    if let Some(pos) = list
        .iter()
        .position(|r| r.get("id").and_then(Value::as_str) == Some(id))
    {
        if list[pos]
            .get("ephemeral")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err("ephemeral_route");
        }
        if list[pos]
            .get("managed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || matches!(id, "direct" | "proxy-pool" | "deepai-clean")
        {
            return Err("protected_route");
        }
        let mut next = list[pos].as_object().cloned().unwrap_or_default();
        let old_url = next.get("url").and_then(Value::as_str).map(str::to_owned);
        let new_url = input.get("url").and_then(Value::as_str);
        let url_changed = new_url.is_some() && !same_server(new_url, old_url.as_deref());
        if url_changed && (input.get("token").and_then(Value::as_str) == Some(MASK)
            || (!input.contains_key("token") && !is_masked_or_empty(next.get("token"))))
        {
            return Err("Enter the access token again for the new server.");
        }
        for (k, v) in input {
            if k == "token" && v.as_str() == Some(MASK) {
                continue;
            }
            next.insert(k.clone(), v.clone());
        }
        let saved = Value::Object(next);
        list[pos] = saved.clone();
        return Ok(saved);
    }
    let mut created = input.clone();
    created.insert("id".into(), Value::String(id.to_owned()));
    if is_masked_or_empty(created.get("token")) {
        created.insert("token".into(), Value::String(String::new()));
    }
    created.entry("enabled").or_insert(Value::Bool(true));
    let saved = Value::Object(created);
    list.push(saved.clone());
    Ok(saved)
}

pub fn delete_route(settings: &mut Value, id: &str) -> Result<(), &'static str> {
    if matches!(id, "direct" | "proxy-pool" | "psiphon" | "surfshark") {
        return Err("protected_route");
    }
    if settings.get("routeId").and_then(Value::as_str) == Some(id) {
        return Err("active_route");
    }
    let list = ensure_array(settings, "routes")?;
    if list.iter().any(|r| {
        r.get("id").and_then(Value::as_str) == Some(id)
            && (r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                || r.get("managed").and_then(Value::as_bool).unwrap_or(false))
    }) {
        return Err("protected_route");
    }
    if !super::route_edit::sole_users(settings, id).is_empty() {
        return Err("only_provider_route");
    }
    let list = ensure_array(settings, "routes")?;
    let before = list.len();
    list.retain(|r| r.get("id").and_then(Value::as_str) != Some(id));
    if list.len() == before {
        return Err("not_found");
    }
    // Strip deleted route ID from provider route lists.
    if let Some(providers) = settings.get_mut("providers").and_then(Value::as_array_mut) {
        for p in providers {
            if p["routeId"] == id {
                p.as_object_mut().unwrap().remove("routeId");
            }
            if let Some(ids) = p
                .get_mut("routes")
                .and_then(|r| r.get_mut("ids"))
                .and_then(Value::as_array_mut)
            {
                ids.retain(|x| x.as_str() != Some(id));
                if let Some(obj) = p.as_object_mut() {
                    if let Some(paused) = obj
                        .get_mut("routes")
                        .and_then(|v| v.get_mut("paused"))
                        .and_then(Value::as_array_mut)
                    {
                        paused.retain(|v| v != id);
                    }
                    normalize_provider_routes(obj);
                }
            }
        }
    }
    Ok(())
}

pub fn delete_key(settings: &mut Value, id: &str) -> Result<(), &'static str> {
    let list = ensure_array(settings, "keys")?;
    if list.len() <= 1
        && list
            .iter()
            .any(|k| k.get("id").and_then(Value::as_str) == Some(id))
    {
        return Err("last_key");
    }
    let before = list.len();
    list.retain(|k| k.get("id").and_then(Value::as_str) != Some(id));
    if list.len() == before {
        return Err("not_found");
    }
    if settings.get("defaultKeyId").and_then(Value::as_str) == Some(id)
        && let Some(root) = settings.as_object_mut()
    {
        root.remove("defaultKeyId");
    }
    if let Some(mcp) = settings.get_mut("mcp").and_then(Value::as_object_mut) {
        if let Some(bks) = mcp.get_mut("builtinKeys").and_then(Value::as_array_mut) {
            let removed = bks.iter().any(|v| v.as_str() == Some(id));
            bks.retain(|v| v.as_str() != Some(id));
            if removed && bks.is_empty() {
                mcp.insert("builtin".into(), json!(false));
            }
        }
        if let Some(srvs) = mcp.get_mut("servers").and_then(Value::as_array_mut) {
            for srv in srvs {
                if let Some(ks) = srv.get_mut("keys").and_then(Value::as_array_mut) {
                    if !ks.iter().any(|v| v.as_str() == Some(id)) {
                        continue;
                    }
                    ks.retain(|v| v.as_str() != Some(id));
                    if ks.is_empty()
                        && let Some(so) = srv.as_object_mut()
                    {
                        so.remove("keys");
                        so.insert("enabled".into(), json!(false));
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_preserves_masked_secrets_and_protects_active_and_direct_routes() {
        let mut settings = json!({
            "routeId": "r1",
            "providers": [],
            "routes": [
                { "id": "direct", "kind": "direct", "enabled": true },
                { "id": "eph", "kind": "proxy", "enabled": true, "ephemeral": true }
            ],
            "keys": []
        });

        let p_in = json!({ "id": "p1", "kind": "openai", "baseUrl":"https://example.invalid", "name": "One", "apiKey": "sk-real" })
            .as_object()
            .unwrap()
            .clone();
        upsert_provider(&mut settings, &p_in).unwrap();
        let p_edit = json!({ "id": "p1", "name": "One Renamed", "apiKey": MASK })
            .as_object()
            .unwrap()
            .clone();
        let updated = upsert_provider(&mut settings, &p_edit).unwrap();
        assert_eq!(updated["apiKey"], "sk-real");
        assert_eq!(updated["name"], "One Renamed");
        delete_provider(&mut settings, "p1").unwrap();
        assert_eq!(
            delete_provider(&mut settings, "p1").unwrap_err(),
            "not_found"
        );

        let r_in = json!({ "id": "r1", "kind": "proxy", "url":"http://localhost:9000", "token": "rt-secret" })
            .as_object()
            .unwrap()
            .clone();
        upsert_route(&mut settings, &r_in).unwrap();
        let r_edit = json!({ "id": "r1", "token": MASK })
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(
            upsert_route(&mut settings, &r_edit).unwrap()["token"],
            "rt-secret"
        );
        assert_eq!(
            delete_route(&mut settings, "direct").unwrap_err(),
            "protected_route"
        );
        assert_eq!(
            delete_route(&mut settings, "r1").unwrap_err(),
            "active_route"
        );
        let eph_edit = json!({ "id": "eph", "enabled": false })
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(
            upsert_route(&mut settings, &eph_edit).unwrap_err(),
            "ephemeral_route"
        );

        settings["keys"] = json!([{ "id": "k1" }]);
        assert_eq!(delete_key(&mut settings, "k1").unwrap_err(), "last_key");
        settings["keys"] = json!([{ "id": "k1" }, { "id": "k2" }]);
        delete_key(&mut settings, "k1").unwrap();
    }

    #[test]
    fn invalid_config_does_not_mutate_settings() {
        let mut s = json!({"providers":[{"id":"a","kind":"openai","baseUrl":"https://example.invalid"}],"routes":[]});
        let before = s.clone();
        for v in [
            json!({"kind":"zz"}),
            json!({"kind":"openai","baseUrl":"nope"}),
            json!({"id":"a","kind":"opencode"}),
        ] {
            assert!(upsert_provider(&mut s, v.as_object().unwrap()).is_err());
        }
        for v in [
            json!({"kind":"x"}),
            json!({"kind":"relay","url":"HTTP://example.invalid"}),
            json!({"kind":"proxy","url":"file:///tmp"}),
        ] {
            assert!(upsert_route(&mut s, v.as_object().unwrap()).is_err());
        }
        assert_eq!(s, before);
    }

    #[test]
    fn provider_kind_is_immutable_and_only_local_relays_allow_http() {
        let mut settings = json!({"providers":[{"id":"opencode","kind":"free"}],"routes":[]});
        let input = json!({"kind":"openai","name":"Typed","baseUrl":"http://127.0.0.1:9/v1"});
        let saved = upsert_provider(&mut settings, input.as_object().unwrap()).unwrap();
        let before = settings.clone();
        for change in [
            json!({"id":saved["id"],"kind":"kilo"}),
            json!({"id":"opencode","kind":"openai","baseUrl":"http://127.0.0.1:9/v1"}),
        ] {
            assert!(upsert_provider(&mut settings, change.as_object().unwrap()).is_err());
        }
        let mut relay = json!({"kind":"relay","url":"http://relay.example.com/","token":"synthetic"});
        let error = upsert_route(&mut settings, relay.as_object().unwrap()).unwrap_err();
        assert!(error.to_lowercase().contains("https"));
        assert_eq!(settings, before);
        relay["url"] = json!("http://127.0.0.1:9/");
        upsert_route(&mut settings, relay.as_object().unwrap()).unwrap();
    }

    #[test]
    fn generates_and_stores_ids_and_normalizes_provider_routes() {
        let mut settings = json!({ "providers": [], "routes": [{"id":"r1","kind":"relay"}], "keys": [] });
        let p_in = json!({ "kind": "openai", "baseUrl":"https://example.invalid", "name": "My OpenAI", "routes": { "ids": ["r1"] } })
            .as_object()
            .unwrap()
            .clone();
        for bad in [json!({"ids":["r1","missing"]}), json!({"ids":[null]}), json!({})] {
            let mut input = p_in.clone();
            input.insert("routes".into(),bad);
            assert!(upsert_provider(&mut settings, &input).is_err());
            assert_eq!(settings["providers"],json!([]));
        }
        let saved_p = upsert_provider(&mut settings, &p_in).unwrap();
        let pid = saved_p["id"].as_str().unwrap().to_owned();
        assert!(!pid.is_empty());
        assert_eq!(settings["providers"][0]["id"], pid);
        assert_eq!(settings["providers"][0]["routeId"], "r1");

        let p_clear = json!({ "id": pid, "routes": null })
            .as_object()
            .unwrap()
            .clone();
        let cleared = upsert_provider(&mut settings, &p_clear).unwrap();
        assert!(cleared.get("routes").is_none());
        assert_eq!(cleared["routeId"], "");

        let r_in = json!({ "kind": "proxy", "url": "http://127.0.0.1:8080" })
            .as_object()
            .unwrap()
            .clone();
        let saved_r = upsert_route(&mut settings, &r_in).unwrap();
        let rid = saved_r["id"].as_str().unwrap().to_owned();
        assert!(!rid.is_empty());
        assert_eq!(settings["routes"][1]["id"], rid);
    }
}

#[cfg(test)]
#[path = "credential_edit_tests.rs"]
mod credential_edit_tests;
