//! Exercise the real key writer, vault round trip and admission reader together.
use super::*;
use crate::gateway::{model_registry::ModelRecord, native_keys::ClientKey};

fn registry(entries: &[(&str, &str)]) -> ModelRegistry {
    let models = ModelRegistry::default();
    for &(id, upstream) in entries {
        models.upsert(ModelRecord {
            id: id.into(),
            upstream_id: upstream.into(),
            ..Default::default()
        });
    }
    models
}

fn reload(settings: &Value) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [43u8; 32]).unwrap();
    crate::storage::save_settings(root, settings.clone()).unwrap();
    let read = crate::storage::load_settings(root).unwrap();
    assert_eq!(read["keys"], settings["keys"]);
    read
}

fn new_key(models: &ModelRegistry, grants: Value) -> Value {
    let mut settings = json!({"providers":[],"keys":[]});
    let body = json!({"models":grants,"modelGrantKinds":{"a/vendor/model":"upstream","unknown/model":"upstream"}});
    let key = create(&mut settings, &body, models).unwrap();
    assert_eq!(key["models"], grants);
    reload(&settings)
}

fn allowed(key: &Value, id: &str, upstream: &str) -> bool {
    ClientKey::read(key).may_use(id, upstream)
}

#[test]
fn vault_preserves_grant_scope_when_catalog_ids_disappear_or_collide() {
    let initial = registry(&[("a/vendor/model", "vendor/model")]);
    let all = new_key(
        &initial,
        json!(["a/vendor/model", "vendor/model", "bare", "unknown/model"]),
    );
    assert_eq!(
        all["keys"][0]["modelGrantKinds"],
        json!({
            "a/vendor/model":"qualified","vendor/model":"upstream","bare":"upstream","unknown/model":"qualified"
        })
    );
    let qualified = new_key(
        &registry(&[
            ("a/vendor/model", "vendor/model"),
            ("b/a/vendor/model", "a/vendor/model"),
        ]),
        json!(["a/vendor/model"]),
    );
    let key = &qualified["keys"][0];
    assert!(allowed(key, "a/vendor/model", "vendor/model"));
    assert!(!allowed(key, "b/a/vendor/model", "a/vendor/model"));
    let later = reload(&qualified);
    assert!(!allowed(
        &later["keys"][0],
        "b/a/vendor/model",
        "a/vendor/model"
    ));
    assert!(allowed(&later["keys"][0], "a/vendor/model", "vendor/model"));
    let alias = new_key(&initial, json!(["vendor/model"]));
    let key = &alias["keys"][0];
    assert!(allowed(key, "a/vendor/model", "vendor/model"));
    assert!(allowed(key, "b/vendor/model", "vendor/model"));
    assert!(!allowed(key, "vendor/model", "different"));
    assert!(allowed(
        &reload(&alias)["keys"][0],
        "b/vendor/model",
        "vendor/model"
    ));
    assert!(!allowed(key, "b/a/vendor/model", "a/vendor/model"));
    let bare = new_key(&initial, json!(["model"]));
    let key = &bare["keys"][0];
    assert!(!allowed(key, "a/vendor/model", "vendor/model"));
    assert!(!allowed(key, "missing/anything/model", ""));
    assert!(allowed(key, "accounting/model", "model"));
    let collision = registry(&[
        ("vendor/model", "different"),
        ("a/vendor/model", "vendor/model"),
    ]);
    let exact = new_key(&collision, json!(["vendor/model"]));
    let key = &exact["keys"][0];
    assert_eq!(key["modelGrantKinds"], json!({"vendor/model":"qualified"}));
    assert!(allowed(key, "vendor/model", "different"));
    assert!(!allowed(key, "a/vendor/model", "vendor/model"));
    assert!(!allowed(
        &reload(&exact)["keys"][0],
        "a/vendor/model",
        "vendor/model"
    ));
}

#[test]
fn whole_list_edits_keep_prior_decisions_and_fail_closed_for_legacy_slashes() {
    let initial = registry(&[("a/vendor/model", "vendor/model")]);
    let mut settings = new_key(&initial, json!(["a/vendor/model", "vendor/model"]));
    let id = settings["keys"][0]["id"].clone();
    let later = registry(&[
        ("b/a/vendor/model", "a/vendor/model"),
        ("vendor/model", "different"),
        ("b/vendor/model", "vendor/model"),
    ]);
    let edited=update(&mut settings,&json!({"id":id,"name":"Edited","models":["vendor/model","a/vendor/model","b/vendor/model"],"modelGrantKinds":{"a/vendor/model":"upstream","vendor/model":"qualified"}}),&later).unwrap();
    assert_eq!(
        edited["modelGrantKinds"],
        json!({"vendor/model":"upstream","a/vendor/model":"qualified","b/vendor/model":"qualified"})
    );
    assert!(!allowed(&edited, "b/a/vendor/model", "a/vendor/model"));
    assert!(allowed(&edited, "b/vendor/model", "vendor/model"));
    assert!(!allowed(&edited, "vendor/model", "different"));
    assert_eq!(reload(&settings)["keys"][0], edited);
    let mut legacy = json!({"keys":[{"id":"old","models":["a/vendor/model","vendor/model"]}]});
    let key = &legacy["keys"][0];
    assert!(allowed(key, "a/vendor/model", "vendor/model"));
    assert!(!allowed(key, "b/a/vendor/model", "a/vendor/model"));
    assert!(!allowed(
        &json!({"models":["vendor/model"]}),
        "a/vendor/model",
        "vendor/model"
    ));
    assert!(key.get("modelGrantKinds").is_none());
    let saved = update(
        &mut legacy,
        &json!({"id":"old","models":["a/vendor/model","vendor/model"]}),
        &initial,
    )
    .unwrap();
    assert_eq!(
        saved["modelGrantKinds"],
        json!({"a/vendor/model":"qualified","vendor/model":"qualified"})
    );
    assert!(!allowed(&saved, "b/a/vendor/model", "a/vendor/model"));
    let mut unknown = new_key(&initial, json!(["unknown/model"]));
    let id = unknown["keys"][0]["id"].clone();
    let discovered = registry(&[("a/unknown/model", "unknown/model")]);
    assert!(!allowed(
        &unknown["keys"][0],
        "a/unknown/model",
        "unknown/model"
    ));
    let saved = update(
        &mut unknown,
        &json!({"id":id,"models":["unknown/model"]}),
        &discovered,
    )
    .unwrap();
    assert_eq!(saved["modelGrantKinds"]["unknown/model"], "qualified");
    assert!(!allowed(&saved, "a/unknown/model", "unknown/model"));
}

#[test]
fn grant_edits_are_atomic_and_client_metadata_is_ignored() {
    let models = registry(&[("a/model", "model")]);
    let mut settings = new_key(&models, json!(["a/model"]));
    let id = settings["keys"][0]["id"].clone();
    let before = settings.clone();
    let refusal = update(
        &mut settings,
        &json!({"id":id,"models":["model"],"expiresAt":-1}),
        &models,
    )
    .unwrap_err();
    assert!(refusal.message.contains("Expiry"));
    assert_eq!(settings, before);
    assert_eq!(reload(&settings)["keys"], before["keys"]);
    let malicious = json!({"modelGrantKinds":{"a/model":"upstream"}});
    assert!(
        fields(&malicious, &before["keys"][0], &models)
            .unwrap()
            .is_empty()
    );
    let edited = update(
        &mut settings,
        &json!({"id":id,"enabled":false,"modelGrantKinds":malicious["modelGrantKinds"]}),
        &models,
    )
    .unwrap();
    assert_eq!(
        edited["modelGrantKinds"],
        before["keys"][0]["modelGrantKinds"]
    );
    let mut legacy = json!({"keys":[{"id":"old","models":["vendor/model"]}]});
    let old = update(&mut legacy, &json!({"id":"old","name":"Edited"}), &models).unwrap();
    assert!(old.get("modelGrantKinds").is_none());
    let changed = update(&mut settings, &json!({"id":id,"models":["model"]}), &models).unwrap();
    assert_eq!(changed["modelGrantKinds"], json!({"model":"upstream"}));
    let empty = update(&mut settings, &json!({"id":id,"models":[]}), &models).unwrap();
    assert_eq!(empty["models"], json!([]));
    assert_eq!(empty["modelGrantKinds"], json!({}));
    assert!(allowed(&empty, "anything", "anything"));
    let special = registry(&[("a/proto", "__proto__"), ("a/constructor", "constructor")]);
    let v = new_key(&special, json!(["__proto__", "constructor"]));
    let key = &v["keys"][0];
    assert_eq!(key["modelGrantKinds"]["__proto__"], "upstream");
    assert!(allowed(key, "a/proto", "__proto__"));
    assert!(allowed(key, "a/constructor", "constructor"));
}
