//! Native Rust CRUD operations for providers, routes, and client API keys.
//! Preserves masked secrets (`••••••••`) on edit and protects ephemeral/active routes.
#![allow(dead_code)]
use serde_json::{Map, Value, json};

const MASK: &str = "••••••••";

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

pub fn upsert_provider(
    settings: &mut Value,
    input: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing_id")?;
    let list = ensure_array(settings, "providers")?;
    if let Some(pos) = list
        .iter()
        .position(|p| p.get("id").and_then(Value::as_str) == Some(id))
    {
        let mut next = list[pos].as_object().cloned().unwrap_or_default();
        for (k, v) in input {
            if k == "apiKey" && v.as_str() == Some(MASK) {
                continue;
            }
            next.insert(k.clone(), v.clone());
        }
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
    if is_masked_or_empty(created.get("apiKey")) {
        created.insert("apiKey".into(), Value::String(String::new()));
    }
    created.entry("enabled").or_insert(Value::Bool(true));
    let saved = Value::Object(created);
    list.push(saved.clone());
    Ok(saved)
}

pub fn delete_provider(settings: &mut Value, id: &str) -> Result<(), &'static str> {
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
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing_id")?;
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
        let mut next = list[pos].as_object().cloned().unwrap_or_default();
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
    if is_masked_or_empty(created.get("token")) {
        created.insert("token".into(), Value::String(String::new()));
    }
    created.entry("enabled").or_insert(Value::Bool(true));
    let saved = Value::Object(created);
    list.push(saved.clone());
    Ok(saved)
}

pub fn delete_route(settings: &mut Value, id: &str) -> Result<(), &'static str> {
    if id == "direct" {
        return Err("protected_route");
    }
    if settings.get("routeId").and_then(Value::as_str) == Some(id) {
        return Err("active_route");
    }
    let list = ensure_array(settings, "routes")?;
    let before = list.len();
    list.retain(|r| r.get("id").and_then(Value::as_str) != Some(id));
    if list.len() == before {
        return Err("not_found");
    }
    Ok(())
}

pub fn create_key(
    settings: &mut Value,
    id: &str,
    name: &str,
    value: &str,
) -> Result<Value, &'static str> {
    if id.is_empty() || value.is_empty() {
        return Err("invalid_key");
    }
    let list = ensure_array(settings, "keys")?;
    if list
        .iter()
        .any(|k| k.get("id").and_then(Value::as_str) == Some(id))
    {
        return Err("duplicate_id");
    }
    let record = json!({
        "id": id,
        "name": name,
        "value": value,
        "enabled": true,
    });
    list.push(record.clone());
    Ok(record)
}

pub fn delete_key(settings: &mut Value, id: &str) -> Result<(), &'static str> {
    let list = ensure_array(settings, "keys")?;
    let before = list.len();
    list.retain(|k| k.get("id").and_then(Value::as_str) != Some(id));
    if list.len() == before {
        return Err("not_found");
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

        let p_in = json!({ "id": "p1", "kind": "openai", "name": "One", "apiKey": "sk-real" })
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

        let r_in = json!({ "id": "r1", "kind": "proxy", "token": "rt-secret" })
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

        create_key(&mut settings, "k1", "CLI", "pg-secret").unwrap();
        assert_eq!(
            create_key(&mut settings, "k1", "Dup", "pg-2").unwrap_err(),
            "duplicate_id"
        );
        delete_key(&mut settings, "k1").unwrap();
    }
}
