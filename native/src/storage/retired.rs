//! Retire the built-in desktop workspace without touching client keys or provider data.
use serde_json::Value;

pub(super) fn clean(settings: &mut Value) -> bool {
    let Some(obj) = settings.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for field in [
        "agent",
        "agentBackups",
        "agentFreeAllowDrift",
        "agentMaxSteps",
    ] {
        changed |= obj.remove(field).is_some();
    }
    if let Some(mcp) = obj.get_mut("mcp").and_then(Value::as_object_mut) {
        changed |= mcp.remove("agentTools").is_some();
    }
    let mut reset = false;
    let default = obj.get("defaultKeyId").cloned();
    if let Some(keys) = obj.get_mut("keys").and_then(Value::as_array_mut) {
        keys.retain(|key| {
            if key["agent"] != true {
                return true;
            }
            reset |= default.as_ref().is_some_and(|id| id == &key["id"]);
            changed = true;
            false
        });
    }
    if reset {
        obj.remove("defaultKeyId");
    }
    changed
}

#[test]
fn retirement_is_idempotent_and_preserves_external_clients() {
    let mut s = serde_json::json!({
        "agent":{"trustedFolders":["old"]}, "agentBackups":true, "agentMaxSteps":20, "agentFreeAllowDrift":true,
        "keys":[{"id":"internal","agent":true},{"id":"user","name":"Polygate Agent"}],
        "defaultKeyId":"internal", "mcp":{"agentTools":[1],"servers":[{"keys":["internal"]}]},
        "freebuff":{"workspace":{"enabled":true}}
    });
    assert!(clean(&mut s));
    let expected = serde_json::json!({
        "keys":[{"id":"user","name":"Polygate Agent"}],
        "mcp":{"servers":[{"keys":["internal"]}]},
        "freebuff":{"workspace":{"enabled":true}}
    });
    assert_eq!(s, expected);
    assert!(!clean(&mut s));
    assert_eq!(s, expected);
    assert_eq!(
        s["keys"],
        serde_json::json!([{"id":"user","name":"Polygate Agent"}])
    );
    assert!(s.get("defaultKeyId").is_none());
    assert!(s.get("agent").is_none());
    assert!(s["mcp"].get("agentTools").is_none());
    assert_eq!(s["mcp"]["servers"][0]["keys"][0], "internal");
    assert_eq!(s["freebuff"]["workspace"]["enabled"], true);
}
