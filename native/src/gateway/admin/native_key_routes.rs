//! Creating and editing client API keys, with the same limits as the dialog.
use super::model_registry::ModelRegistry;
use super::native_keys::{KeyGate, Refusal, new_secret, whole};
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};

type Fields = Vec<(&'static str, Option<Value>)>;

fn refuse(status: StatusCode, message: impl Into<String>) -> Refusal {
    Refusal::new(status, "invalid_request_error", message)
}

fn bounded(raw: &Value, high: u64, label: &str) -> Result<Option<Value>, Refusal> {
    let blank = raw.is_null() || raw == "" || raw.as_f64() == Some(0.0);
    if blank {
        return Ok(None);
    }
    let number = raw
        .as_f64()
        .or_else(|| raw.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|n: &f64| (1.0..=high as f64).contains(n));
    match number {
        Some(n) => Ok(Some(json!(n.floor() as u64))),
        None => Err(refuse(
            StatusCode::BAD_REQUEST,
            format!("{label} must be between 1 and {high}"),
        )),
    }
}

fn legacy_kind(grant: &str) -> &'static str {
    // Unknown names with a slash stay provider-qualified, so removing a model
    // from the catalog never widens a grant.
    if grant.contains('/') {
        "qualified"
    } else {
        "upstream"
    }
}

/// What each allowed name means is decided here, never taken from the request.
/// Names the key already had keep their meaning.
fn grant_kinds(grants: &[String], saved: &Value, models: &ModelRegistry) -> Value {
    let known = models.all();
    let kept: Vec<&str> = saved["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut kinds = Map::new();
    for grant in grants {
        let kind = if kept.contains(&grant.as_str()) {
            match saved["modelGrantKinds"][grant].as_str() {
                Some("upstream") => "upstream",
                Some(_) => "qualified",
                None => legacy_kind(grant),
            }
        } else if known.iter().any(|m| m.id == *grant) {
            "qualified"
        } else if known.iter().any(|m| m.upstream_id == *grant) {
            "upstream"
        } else {
            legacy_kind(grant)
        };
        kinds.insert(grant.clone(), json!(kind));
    }
    Value::Object(kinds)
}

/// The accepted fields of a request. `None` removes a saved limit.
fn fields(body: &Value, saved: &Value, models: &ModelRegistry) -> Result<Fields, Refusal> {
    let mut out = Fields::new();
    let given = |field: &str| body.get(field);
    if let Some(name) = given("name") {
        let name = name.as_str().filter(|s| !s.is_empty()).unwrap_or("API key");
        let name: String = name.chars().take(80).collect();
        out.push(("name", Some(json!(name))));
    }
    if let Some(limit) = given("limit") {
        let limit = bounded(limit, 64, "Concurrent limit")?.unwrap_or(json!(0));
        out.push(("limit", Some(limit)));
    }
    for (field, high, label) in [
        ("rpm", 100_000, "Requests per minute"),
        ("tpm", 1_000_000_000, "Tokens per minute"),
        ("budget", 1_000_000_000_000, "Token budget"),
    ] {
        if let Some(raw) = given(field) {
            out.push((field, bounded(raw, high, label)?));
        }
    }
    if let Some(list) = given("models") {
        let grants: Vec<String> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| s.chars().count() < 200)
            .take(200)
            .map(str::to_owned)
            .collect();
        let kinds = grant_kinds(&grants, saved, models);
        out.push(("models", Some(json!(grants))));
        out.push(("modelGrantKinds", Some(kinds)));
    }
    if let Some(raw) = given("expiresAt") {
        let at = whole(raw);
        let blank = raw.is_null() || raw == "" || raw == false || raw.as_f64() == Some(0.0);
        if !blank && at < super::native_keys::now_ms() {
            return Err(refuse(
                StatusCode::BAD_REQUEST,
                "Expiry must be a date in the future",
            ));
        }
        out.push(("expiresAt", (!blank).then(|| json!(at))));
    }
    if let Some(enabled) = given("enabled") {
        let on = !matches!(enabled, Value::Null | Value::Bool(false)) && *enabled != 0;
        out.push(("enabled", Some(json!(on))));
    }
    Ok(out)
}

fn apply(key: &mut Map<String, Value>, fields: Fields) {
    for (field, value) in fields {
        match value {
            Some(value) => key.insert(field.to_owned(), value),
            None => key.remove(field),
        };
    }
}

fn secret() -> Result<Value, Refusal> {
    new_secret().map(Value::String).map_err(|_| {
        refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot create a new secret",
        )
    })
}

fn create(settings: &mut Value, body: &Value, models: &ModelRegistry) -> Result<Value, Refusal> {
    let mut key = Map::new();
    for (field, value) in [
        ("id", json!(uuid::Uuid::new_v4().to_string())),
        ("name", json!("Coding client")),
        ("value", secret()?),
        ("enabled", json!(true)),
        ("limit", json!(0)),
        ("created", json!(super::native_keys::now_ms())),
        ("used", json!(0)),
        ("requests", json!(0)),
    ] {
        key.insert(field.to_owned(), value);
    }
    apply(&mut key, fields(body, &Value::Null, models)?);
    if body["default"] == true {
        settings["defaultKeyId"] = key["id"].clone();
    }
    let key = Value::Object(key);
    match settings["keys"].as_array_mut() {
        Some(keys) => keys.push(key.clone()),
        None => settings["keys"] = json!([key.clone()]),
    }
    Ok(key)
}

fn update(settings: &mut Value, body: &Value, models: &ModelRegistry) -> Result<Value, Refusal> {
    let id = body["id"].as_str().unwrap_or_default();
    let key = settings["keys"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .find(|k| k["id"] == id)
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "Key not found"))?;
    let fields = fields(body, key, models)?;
    let entry = key
        .as_object_mut()
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "Key not found"))?;
    apply(entry, fields);
    if body["resetUsage"] == true {
        entry.insert("used".into(), json!(0));
        entry.insert("requests".into(), json!(0));
    }
    if body["regenerate"] == true {
        entry.insert("value".into(), secret()?);
    }
    let saved = key.clone();
    if body["default"] == true {
        settings["defaultKeyId"] = json!(id);
    }
    Ok(saved)
}

fn respond(refusal: &Refusal) -> Response {
    super::native_inference::refusal_response(None, refusal)
}

fn finish(gate: &KeyGate, root: &std::path::Path, body: &Value, key: Value) -> Response {
    gate.invalidate_identity(key["id"].as_str().unwrap_or_default());
    if body["resetUsage"] == true {
        gate.reset(root, key["id"].as_str().unwrap_or_default());
    }
    let mut shown = json!({ "keys": [key] });
    gate.overlay(&mut shown);
    let key = shown["keys"][0].take();
    super::direct::json_response(StatusCode::OK, json!({ "ok": true, "key": key }))
}

/// Handles `/admin/keys` and `/admin/keys/update`. The caller has checked that
/// the request is signed in.
pub(super) async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Result<Response, Body> {
    let edit = match (method, path) {
        (&Method::POST, "/admin/keys") => create,
        (&Method::POST, "/admin/keys/update") => update,
        _ => return Err(body),
    };
    let parsed = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object);
    let Some(body) = parsed else {
        return Ok(respond(&refuse(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object",
        )));
    };
    let saved = crate::storage::update_settings(&state.backend.state_dir, |settings| {
        edit(settings, &body, &state.models)
    });
    Ok(match saved {
        Ok(Ok(key)) => finish(&state.keys, &state.backend.state_dir, &body, key),
        Ok(Err(refusal)) => respond(&refusal),
        Err(_) => respond(&refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The key could not be saved",
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::ModelRecord;

    #[test]
    fn edits_validate_limits_and_keep_the_meaning_of_saved_grants() {
        let models = ModelRegistry::default();
        models.upsert(ModelRecord {
            id: "oa/new".into(),
            upstream_id: "new".into(),
            ..Default::default()
        });
        let mut settings = json!({"keys":[{"id":"k","value":"old","rpm":5,"used":9,
            "models":["gone/m"],"modelGrantKinds":{"gone/m":"upstream"}}]});
        let ask = json!({"id":"k","rpm":0,"tpm":"250","limit":3.7,"default":true,"regenerate":true,
            "value":"chosen","used":0,"models":["gone/m","oa/new","new","other/x"]});
        let key = update(&mut settings, &ask, &models).unwrap();
        assert!(key.get("rpm").is_none());
        assert_eq!((&key["tpm"], &key["limit"]), (&json!(250), &json!(3)));
        assert_eq!(key["used"], 9);
        assert!(key["value"].as_str().unwrap().starts_with("pg_"));
        assert_eq!(settings["defaultKeyId"], "k");
        assert_eq!(
            key["modelGrantKinds"],
            json!({"gone/m":"upstream","oa/new":"qualified","new":"upstream","other/x":"qualified"})
        );
        for bad in [
            json!({"limit":65}),
            json!({"rpm":-1}),
            json!({"budget":"many"}),
            json!({"expiresAt":5}),
        ] {
            assert!(create(&mut settings, &bad, &models).is_err(), "{bad}");
        }
        let key = create(&mut settings, &json!({"id":"mine","name":""}), &models).unwrap();
        assert!(key["id"] != "mine" && key["name"] == "API key");
        assert_eq!(settings["keys"].as_array().unwrap().len(), 2);
    }

    // model-grant-metadata.test.ts at cf81e39. Exercise both the admin writer
    // and permission evaluator after serializing and reloading the saved key.
    fn permitted(key: &Value, id: &str, upstream: Option<&str>) -> bool {
        let grants: Vec<String> = serde_json::from_value(key["models"].clone()).unwrap();
        let kinds = serde_json::from_value(key["modelGrantKinds"].clone()).unwrap();
        crate::gateway::grants::allowed(id, upstream, &grants, &kinds)
    }

    #[test]
    fn legacy_aliases_match_exactly_and_invalid_kinds_stay_qualified() {
        let bare = json!({"models":["model"],"modelGrantKinds":{}});
        assert!(permitted(&bare, "a/model", Some("model")));
        assert!(!permitted(&bare, "b/vendor/model", Some("vendor/model")));
        assert!(!permitted(&bare, "missing/model", None));
        assert!(permitted(&bare, "auto", None));
        assert!(permitted(&bare, "auto:smart", None));
        for kinds in [json!({}), json!({"a/model":"typo"})] {
            let key = json!({"models":["a/model"],"modelGrantKinds":kinds});
            assert!(!permitted(&key, "b/a/model", Some("a/model")));
            assert!(permitted(&key, "a/model", None));
        }
    }

    #[test]
    fn catalog_collisions_do_not_change_retained_grants_after_reload() {
        let registry = ModelRegistry::default();
        for upstream in ["vendor/model", "__proto__", "constructor"] {
            registry.upsert(ModelRecord {
                id: format!("a/{upstream}"),
                upstream_id: upstream.into(),
                ..Default::default()
            });
        }
        let mut settings = json!({"keys":[{"id":"k","models":[]}]});
        let body = json!({"id":"k","models":["vendor/model","__proto__","constructor","missing/x"]});
        let saved = update(&mut settings, &body, &registry).unwrap();
        assert_eq!(saved["models"], body["models"]);
        assert_eq!(saved["modelGrantKinds"], json!({
            "vendor/model":"upstream","__proto__":"upstream","constructor":"upstream","missing/x":"qualified"
        }));
        settings = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        registry.upsert(ModelRecord {
            id: "vendor/model".into(), upstream_id: "missing/x".into(), ..Default::default()
        });
        let saved = update(&mut settings, &body, &registry).unwrap();
        for upstream in ["vendor/model", "__proto__", "constructor"] {
            assert!(permitted(&saved, &format!("a/{upstream}"), Some(upstream)));
        }
        assert!(!permitted(&saved, "vendor/model", Some("missing/x")));
        let fresh = create(&mut settings, &body, &registry).unwrap();
        assert_eq!(fresh["modelGrantKinds"]["vendor/model"], "qualified");
        assert!(!permitted(&fresh, "a/vendor/model", Some("vendor/model")));
    }

    #[test]
    fn edits_reject_untrusted_grant_metadata_and_remove_stale_kinds() {
        let models = ModelRegistry::default();
        let mut settings = json!({"keys":[{"id":"k","models":["a/model"],
            "modelGrantKinds":{"a/model":"qualified"}}]});
        let change = json!({"id":"k","enabled":false,"modelGrantKinds":{"a/model":"upstream"}});
        let saved = update(&mut settings, &change, &models).unwrap();
        assert_eq!(saved["modelGrantKinds"]["a/model"], "qualified");
        let before = settings.clone();
        let invalid = json!({"id":"k","models":["model"],"expiresAt":-1});
        assert!(update(&mut settings, &invalid, &models).is_err());
        assert_eq!(settings, before);
        let replace = json!({"id":"k","models":["model"]});
        let saved = update(&mut settings, &replace, &models).unwrap();
        assert_eq!(saved["modelGrantKinds"], json!({"model":"upstream"}));
        let cleared = update(&mut settings, &json!({"id":"k","models":[]}), &models).unwrap();
        assert_eq!(cleared["modelGrantKinds"], json!({}));
        assert_eq!(cleared["models"], json!([]));
        assert!(permitted(&cleared, "anything", None));
    }
}

#[cfg(test)]
#[path = "grant_persistence_tests.rs"]
mod grant_persistence_tests;
