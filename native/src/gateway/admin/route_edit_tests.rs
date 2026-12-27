use super::*;
const OFF: &str = "/admin/routes/toggle";
const DELETE: &str = "/admin/routes/delete";

fn settings() -> Value {
    json!({"routeId":"direct","routes":[
        {"id":"direct","kind":"direct","enabled":true},
        {"id":"a","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8000"},
        {"id":"b","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8001"}]})
}
fn rejects(s: &mut Value, path: &str, id: &str) -> String {
    let before = s.clone();
    let (status, reason) = change(s, path, &json!({"id":id,"enabled":false})).unwrap_err();
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(*s, before);
    reason
}

#[test]
fn active_and_last_permanent_exits_cannot_be_disabled() {
    let mut s = settings();
    rejects(&mut s, OFF, "direct");
    s["routeId"] = json!("a");
    rejects(&mut s, OFF, "a");
    rejects(&mut s, "/admin/routes", "a");
    s["routes"][1]["ephemeral"] = json!(true);
    s["routes"][2]["enabled"] = json!(false);
    rejects(&mut s, OFF, "direct");
    s["routes"][1]["ephemeral"] = json!(false);
    change(&mut s, OFF, &json!({"id":"direct","enabled":false})).unwrap();
    assert_eq!(s["routes"][0]["enabled"], false);
    s["routes"][0]["failures"] = json!(3);
    s["routes"][0]["cooldownUntil"] = json!(999);
    s["routes"][0]["exhaustedUntil"] = json!(777);
    assert!(change(&mut s, OFF, &json!({"id":"direct","enabled":"false"})).is_err());
    change(&mut s, OFF, &json!({"id":"direct","enabled":true})).unwrap();
    assert_eq!(s["routes"][0]["enabled"], true);
    assert_eq!(s["routes"][0]["failures"], 0);
    assert!(s["routes"][0]["cooldownUntil"].is_null());
    assert_eq!(s["routes"][0]["exhaustedUntil"], 777);
}

#[test]
fn protect_last_provider_exit_including_legacy_and_paused_pins() {
    for p in [
        json!({"routeId":"a"}),
        json!({"routes":{"ids":["a"]}}),
        json!({"routes":{"ids":["a"],"paused":["a"]}}),
        json!({"routes":{"ids":["a","b"],"paused":["b"]}}),
    ] {
        let mut s = settings();
        s["providers"] = json!([p]);
        s["providers"][0]["name"] = json!("Own server");
        for path in [DELETE, OFF, "/admin/routes"] {
            assert!(rejects(&mut s, path, "a").contains("Own server"));
        }
    }
    let mut s = settings();
    s["routeId"] = json!("b");
    s["providers"] = json!([{"routeId":"direct"}]);
    rejects(&mut s, OFF, "direct");
}
#[test]
fn remove_spare_exit_from_pins_but_keep_mcp_route() {
    let mut s = settings();
    s["providers"] = json!([{"routeId":"a","routes":{"ids":["a","b"],"paused":["a"]}}]);
    s["mcp"] = json!({"servers":[{"routeId":"a","transport":"http"}]});
    rejects(&mut s, DELETE, "a");
    s["mcp"]["servers"][0]["transport"] = json!("stdio");
    change(&mut s, DELETE, &json!({"id":"a"})).unwrap();
    assert_eq!(
        s["providers"][0]["routes"],
        json!({"ids":["b"],"paused":[]})
    );
    assert_eq!(s["providers"][0]["routeId"], "b");
}
