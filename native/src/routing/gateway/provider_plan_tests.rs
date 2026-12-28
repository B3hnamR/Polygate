use super::*;
use serde_json::json;

fn config() -> Value {
    json!({"routeId":"direct","strategy":"round_robin","routes":[
        {"id":"direct","kind":"direct","enabled":true},
        {"id":"a","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8080"},
        {"id":"b","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8081"},
        {"id":"c","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8082"}
    ],"providers":[]})
}
#[test]
fn pinned_exit_explains_cooldown_and_resumes_through_the_saved_route_handler() {
    let mut settings = config();
    let direct = &mut settings["routes"][0];
    direct["cooldownUntil"] = json!(120000);
    direct["failures"] = json!(0);
    direct["opened"] = json!(3);
    let list = |s: &Value| {
        plan(
            s,
            &json!({"routes":{"ids":["direct"]}}),
            "openai",
            0,
            &AtomicUsize::new(0),
            "own/x",
            true,
        )
    };
    let reason = list(&settings).unwrap_err();
    assert!(reason.contains("Direct connection is resting after errors until 00:02:00 UTC"));
    assert!(reason.contains("Resume it on the Routes page"));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [48u8; 32]).unwrap();
    crate::storage::save_settings(root, settings).unwrap();
    let resume = |id: &str| {
        crate::gateway::route_edit::save(root, "/admin/routes/resume", &json!({"id":id})).status()
    };
    assert_eq!(resume("direct"), 200);
    let s = crate::storage::load_settings(root).unwrap();
    assert_eq!(
        s["routes"][0]["cooldownUntil"].as_u64().unwrap_or_default(),
        0
    );
    assert_eq!(s["routes"][0]["opened"], 0);
    assert_eq!(list(&s).unwrap(), ["direct"]);
    assert_eq!(resume("missing"), 404);
}

#[test]
fn explicit_pins_do_not_escape_to_global_backups_or_public_pool() {
    let mut s = config();
    s["routes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"proxy-pool","kind":"proxy","enabled":true}));
    let cursor = AtomicUsize::new(0);
    let list = |s: &Value, p: &Value, kind: &str| plan(s, p, kind, 100, &cursor, "own/x", true);
    let direct = json!({"routes":{"ids":["direct"]}});
    assert_eq!(list(&s, &direct, "openai").unwrap(), ["direct"]);
    assert!(
        !list(&s, &json!({}), "openai")
            .unwrap()
            .iter()
            .any(|id| id == "proxy-pool")
    );
    let single = json!({"routeId":"a"});
    assert_eq!(list(&s, &single, "openai").unwrap(), ["a"]);
    assert!(
        list(&s, &single, "free")
            .unwrap()
            .iter()
            .any(|id| id == "b")
    );
    s["routes"][1]["enabled"] = json!(false);
    let reason = list(&s, &single, "openai").unwrap_err();
    assert!(reason.contains("a is switched off") && reason.contains("Providers page"));
    assert_eq!(s["routes"][0]["enabled"], true);
    s["routes"][1]["enabled"] = json!(true);
    s["routes"][0]["exhaustedUntil"] = json!(3600100);
    assert!(list(&s, &direct, "free").is_err());
    let backups = json!({"routes":{"ids":["direct"],"backups":true}});
    assert_eq!(list(&s, &backups, "free").unwrap()[0], "a");
    assert_eq!(list(&s, &direct, "openai").unwrap(), ["direct"]);
}

#[test]
fn spread_preview_and_failure_lookups_never_consume_a_turn() {
    let s = config();
    let cursor = AtomicUsize::new(0);
    let p =
        json!({"id":"qa-cursor-140","routes":{"ids":["a","b","c"],"paused":["b"],"spread":true}});
    let next = |peek| plan(&s, &p, "openai", 100, &cursor, "m", peek).unwrap();
    for i in 0..6 {
        let expected = if i % 2 == 0 { ["a", "c"] } else { ["c", "a"] };
        assert_eq!(next(true), expected);
        assert_eq!(next(true), expected);
        assert!(may_advance(&s, &p, expected[1], false));
        assert_eq!(next(false), expected);
    }
    let mut global = s;
    global["routeId"] = json!("b");
    let follow =
        |s: &Value| plan(s, &json!({}), "openai", 100, &cursor, "m", false).unwrap()[0].clone();
    assert_eq!(follow(&global), "b");
    assert_eq!(follow(&global), "b");
    global["rotate"] = json!(true);
    assert_eq!(follow(&global), "a");
    assert_eq!(follow(&global), "b");
}

#[test]
fn paused_routes_keep_their_saved_order_even_when_backups_are_enabled() {
    let settings = config();
    let mut provider = json!({"name":"Check provider","routes":{"ids":["a","b"],"paused":["a"]}});
    let list = |p: &Value| {
        plan(
            &settings,
            p,
            "free",
            0,
            &AtomicUsize::new(0),
            "test/x",
            false,
        )
    };
    assert_eq!(list(&provider).unwrap(), ["b"]);
    assert_eq!(provider["routes"]["ids"], json!(["a", "b"]));
    provider["routes"]["paused"] = json!(["a", "b"]);
    provider["routes"]["backups"] = json!(true);
    assert!(
        list(&provider)
            .unwrap_err()
            .contains("Every route of Check provider is paused")
    );
}
