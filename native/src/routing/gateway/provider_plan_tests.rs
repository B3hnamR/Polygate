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

#[test]
fn global_rotation_honors_latency_scope_and_direct_consent() {
    let mut s = json!({"routeId":"direct","allowDirect":false,"spreadDirect":false,"routes":[
        {"id":"direct","kind":"direct","enabled":true},
        {"id":"p1","kind":"proxy","enabled":true,"latency":150},
        {"id":"p2","kind":"proxy","enabled":true,"latency":50},
        {"id":"p3","kind":"proxy","enabled":false,"latency":10},
        {"id":"p4","kind":"proxy","enabled":true,"latency":20,"models":["special-model"]},
        {"id":"p5","kind":"proxy","enabled":true,"latency":100,"cooldownUntil":60000}
    ]});
    let cursor = AtomicUsize::new(0);
    let list = |s: &Value, p: &Value, model: &str| plan(s, p, "openai", 100, &cursor, model, false);
    assert_eq!(list(&s, &Value::Null, "").unwrap()[0], "direct");
    assert_eq!(list(&s, &json!({"routeId":"p1"}), "").unwrap()[0], "p1");
    assert!(list(&s, &json!({"routeId":"missing"}), "").is_err());
    s["rotate"] = json!(true);
    s["strategy"] = json!("fastest");
    assert_eq!(list(&s, &Value::Null, "general-model").unwrap()[0], "p2");
    assert_eq!(list(&s, &Value::Null, "special-model").unwrap()[0], "p4");
    s["strategy"] = json!("round_robin");
    for id in ["p1", "p2"] {
        assert_eq!(list(&s, &Value::Null, "general-model").unwrap()[0], id);
    }
    for r in &mut s["routes"].as_array_mut().unwrap()[1..] {
        r["cooldownUntil"] = json!(60000);
    }
    assert!(
        list(&s, &Value::Null, "general-model")
            .unwrap_err()
            .contains("Direct fallback is disabled")
    );
}

#[test]
fn incompatible_selected_and_explicit_exits_never_reach_free_provider() {
    let mut s = json!({"routeId":"worker","routes":[
        {"id":"worker","kind":"relay","enabled":true,"only":"kilo"},
        {"id":"direct","kind":"direct","enabled":true}
    ]});
    let cursor = AtomicUsize::new(0);
    let select = |s: &Value, p: &Value, kind: &str| plan(s, p, kind, 100, &cursor, "", true);
    let pinned = json!({"routeId":"worker"});
    assert!(select(&s, &Value::Null, "free").is_err());
    assert!(select(&s, &pinned, "free").is_err());
    for kind in ["kilo", "openai"] {
        assert_eq!(select(&s, &Value::Null, kind).unwrap()[0], "worker");
    }
    s["rotate"] = json!(true);
    assert!(select(&s, &pinned, "free").is_err());
}

#[test]
fn paused_pool_and_paused_pins_stay_out_of_provider_standby() {
    let mut s = json!({"routeId":"b","exhaustedFailover":true,"routes":[
        {"id":"a","kind":"relay","enabled":true},
        {"id":"b","kind":"relay","enabled":true,"exhaustedUntil":60000},
        {"id":"proxy-pool","kind":"proxy","enabled":true},
        {"id":"backup","kind":"relay","enabled":true}
    ]});
    let mut p =
        json!({"id":"free","routes":{"ids":["a","b"],"paused":["a","proxy-pool"],"backups":true}});
    let list = |s: &Value, p: &Value| plan(s, p, "free", 100, &AtomicUsize::new(0), "x", true);
    assert_eq!(list(&s, &p).unwrap(), ["backup"]);
    assert!(
        list(&s, &Value::Null)
            .unwrap()
            .contains(&"proxy-pool".into())
    );
    s["routes"].as_array_mut().unwrap().pop();
    assert!(list(&s, &p).unwrap_err().contains("None of the routes"));
    p["routes"]["paused"] = json!(["a", "b"]);
    assert!(list(&s, &p).unwrap_err().contains("Every provider route"));
}

#[test]
fn shared_relay_selection_rotation_and_latency_are_provider_specific() {
    let mut s = config();
    let cursor = AtomicUsize::new(0);
    let first = |s: &Value, kind: &str| {
        plan(s, &Value::Null, kind, 100, &cursor, "m", false).unwrap()[0].clone()
    };
    s["routes"] =
        json!([{"id":"r","kind":"relay","enabled":true},{"id":"a","kind":"proxy","enabled":true}]);
    s["routeId"] = json!("r");
    for kind in ["openai", "kilo", "free"] {
        assert_eq!(first(&s, kind), "r");
        s["rotate"] = json!(true);
        let mut ids = [first(&s, kind), first(&s, kind)];
        ids.sort();
        assert_eq!(ids, ["a", "r"]);
        s["rotate"] = json!(false);
    }
    s["routes"][0]["only"] = json!("kilo");
    for kind in ["openai", "kilo"] {
        assert_eq!(first(&s, kind), "r");
    }
    let mut s = config();
    s["routes"][0]["exhaustedUntil"] = json!(500);
    s["exhaustedFailover"] = json!(true);
    assert_ne!(first(&s, "free"), "direct");
    for kind in ["openai", "kilo"] {
        assert_eq!(first(&s, kind), "direct");
    }
    s["rotate"] = json!(true);
    s["strategy"] = json!("fastest");
    s["routes"][2]["latency"] = json!(80);
    s["routes"][3]["latency"] = json!(0);
    assert_eq!(first(&s, "openai"), "a");
    s["routes"][1]["latency"] = json!(30);
    assert_eq!(first(&s, "openai"), "c");
    s["routes"][3]["cooldownUntil"] = json!(200);
    assert_eq!(first(&s, "openai"), "a");
}

#[path="rotation_cases.rs"]
mod rotation_cases;

#[test]
fn restricted_relays_stay_out_of_incompatible_backup_and_rotation_plans() {
    let mut s = json!({"routeId":"direct","allowDirect":false,"strategy":"round_robin",
        "routes":[{"id":"direct","kind":"direct","enabled":true},
                  {"id":"r-only","kind":"relay","enabled":true,"only":"kilo"},
                  {"id":"r-open","kind":"relay","enabled":true}]});
    let cursor = AtomicUsize::new(0);
    let list = |settings:&Value, kind:&str| plan(settings, &Value::Null, kind, 100, &cursor, "x", false);
    assert_eq!(list(&s,"kilo").unwrap(), ["direct","r-only","r-open"]);
    for kind in ["free",""] {
        assert_eq!(list(&s,kind).unwrap(), ["direct","r-open"]);
    }
    s["rotate"] = json!(true);
    for expected in ["r-only","r-open"].into_iter().cycle().take(6) {
        assert_eq!(list(&s,"free").unwrap(), ["r-open"]);
        assert_eq!(list(&s,"kilo").unwrap()[0], expected);
    }
    s["routes"].as_array_mut().unwrap().pop();
    assert!(list(&s,"free").is_err());
}
