use super::*;

fn picks(s: &Value, kind: &str) -> Vec<String> {
    let cursor = AtomicUsize::new(0);
    (0..6)
        .map(|_| plan(s, &json!({"kind":kind}), kind, 100, &cursor, "m", false).unwrap()[0].clone())
        .collect()
}

#[test]
fn direct_spread_respects_provider_scope_and_ignores_spent_relays() {
    let mut s = config();
    s["rotate"] = json!(true);
    s["spreadDirect"] = json!(true);
    s["routeId"] = json!("a");
    s["routes"].as_array_mut().unwrap().truncate(2);
    s["routes"][1] = json!({"id":"a","kind":"relay","url":"https://a.example.test","enabled":true});
    assert_eq!(
        picks(&s, "free"),
        ["direct", "a", "direct", "a", "direct", "a"]
    );
    s["routes"][0]["exhaustedUntil"] = json!(5000);
    assert_eq!(picks(&s, "free"), ["a"; 6]);
    assert_eq!(
        picks(&s, "openai"),
        ["direct", "a", "direct", "a", "direct", "a"]
    );
    s["routes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"b","kind":"relay","enabled":true,"url":"https://b.example.test"}));
    s["routeId"] = json!("direct");
    s["spreadDirect"] = json!(false);
    s["rotate"] = json!(false);
    assert_eq!(picks(&s, "free"), ["a"; 6]);
    s["rotate"] = json!(true);
    s["routes"][1]["exhaustedUntil"] = json!(5000);
    assert_eq!(picks(&s, "free"), ["b"; 6]);
}

#[test]
fn rotation_uses_only_eligible_exits_and_respects_direct_fallback_permission() {
    let mut s = config();
    s["routeId"] = json!("a");
    s["rotate"] = json!(true);
    s["exhaustedFailover"] = json!(true);
    s["routes"][1]["exhaustedUntil"] = json!(60000);
    assert_eq!(picks(&s, "free"), ["b", "c", "b", "c", "b", "c"]);
    s["rotate"] = json!(false);
    assert_eq!(picks(&s, "free"), ["b"; 6]);
    s["rotate"] = json!(true);
    for (field, reason) in [
        ("exhaustedUntil", "unavailable or cooling down"),
        ("cooldownUntil", "Direct fallback is disabled"),
    ] {
        for route in &mut s["routes"].as_array_mut().unwrap()[1..] {
            route["exhaustedUntil"] = json!(0);
            route[field] = json!(60000);
        }
        s["allowDirect"] = json!(true);
        assert_eq!(picks(&s, "free"), ["direct"; 6]);
        s["allowDirect"] = json!(false);
        let err = plan(
            &s,
            &Value::Null,
            "free",
            100,
            &AtomicUsize::new(0),
            "m",
            true,
        )
        .unwrap_err();
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn provider_backup_consent_is_required_for_spent_single_route() {
    let mut s = config();
    s["routes"][1]["exhaustedUntil"] = json!(60000);
    let list = |s: &Value, backups| {
        plan(
            s,
            &json!({"routes":{"ids":["a"],"backups":backups}}),
            "free",
            100,
            &AtomicUsize::new(0),
            "m",
            true,
        )
    };
    assert!(
        list(&s, false)
            .unwrap_err()
            .contains("Let it move on to the backup exits")
    );
    assert_eq!(list(&s, true).unwrap(), ["b", "c"]);
    s["exhaustedFailover"] = json!(false);
    assert!(list(&s, true).unwrap_err().contains("disabled in Routing"));
}
