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

#[test]
fn persisted_deletion_preserves_last_paused_pin_and_cleans_spares() {
    for paused in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("vault.key"), [52u8; 32]).unwrap();
        let mut s = settings();
        let pause = if paused { json!(["a"]) } else { json!([]) };
        s["providers"] = json!([
            {"id":"own","name":"Own server","kind":"openai","routes":{"ids":["a"],"paused":pause}},
            {"id":"two","name":"Two","kind":"openai","routes":{"ids":["a","b"],"paused":pause}}
        ]);
        crate::storage::save_settings(root, s.clone()).unwrap();
        for path in [OFF, DELETE] {
            let response = save(root, path, &json!({"id":"a","enabled":false}));
            assert_eq!(response.status(), 409);
            assert_eq!(
                crate::storage::load_settings(root).unwrap()["providers"],
                s["providers"]
            );
        }
        if paused {
            s["providers"].as_array_mut().unwrap().remove(0);
            crate::storage::save_settings(root, s).unwrap();
        }
        let remove = if paused { "a" } else { "b" };
        assert_eq!(save(root, DELETE, &json!({"id":remove})).status(), 200);
        let saved = crate::storage::load_settings(root).unwrap();
        let other = saved["providers"].as_array().unwrap().last().unwrap();
        let expected = if paused { "b" } else { "a" };
        assert_eq!(other["routes"]["ids"], json!([expected]));
        assert_eq!(other["routes"]["paused"], json!([]));
    }
}

#[tokio::test]
async fn dashboard_persists_custom_prefix_pins_and_clear_without_silent_fallback() {
    use crate::gateway::{native_mcp_http, native_server};
    use axum::body::Body;
    use tower::ServiceExt;
    let (dir, state, _, _) = native_mcp_http::tests::fixture().await;
    let mut s = settings();
    s["providers"] = json!([]);
    s["routes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"r","kind":"relay","enabled":true}));
    crate::storage::save_settings(dir.path(), s).unwrap();
    crate::storage::update_settings(dir.path(), |s| {
        s["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"worker","kind":"relay","enabled":true,"only":"kilo"}));
        Ok::<(), &'static str>(())
    })
    .unwrap()
    .unwrap();
    let router = native_server::router(state);
    let post = |patch: Value| {
        let mut body = json!({"name":"Listed","kind":"openai","baseUrl":"http://127.0.0.1:9/v1"});
        body.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        router.clone().oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/admin/providers")
                .header("host", "127.0.0.1:14317")
                .header("authorization", "Bearer adm")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let get = || crate::storage::load_settings(dir.path()).unwrap()["providers"].clone();
    let listed = json!({"idPrefix":"listed","routes":{"ids":["a","direct"],"spread":true}});
    assert_eq!(post(listed.clone()).await.unwrap().status(), 200);
    let first = get();
    assert_eq!(first[0]["id"], "listed");
    assert_eq!(
        first[0]["routes"],
        json!({"ids":["a","direct"],"spread":true,"backups":false})
    );
    assert_eq!(first[0]["routeId"], "a");
    for bad in [
        listed,
        json!({"idPrefix":"auto"}),
        json!({"idPrefix":"invalid!"}),
        json!({"idPrefix":"bad2","routes":{"ids":["nope"]}}),
    ] {
        assert_eq!(post(bad).await.unwrap().status(), 400);
        assert_eq!(get(), first);
    }
    assert_eq!(
        post(json!({"idPrefix":"other","routes":{"ids":["r"]}}))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        post(json!({"id":"listed","routes":null}))
            .await
            .unwrap()
            .status(),
        200
    );
    let saved = get();
    assert!(saved[0].get("routes").is_none());
    assert_eq!(saved[0]["routeId"], "");
    assert_eq!(saved[1]["routeId"], "r");
    for patch in [
        json!({"idPrefix":"mybox","routeId":"direct"}),
        json!({"name":"Test 1 (lab)","routeId":"r"}),
        json!({"name":"Test 1 (lab)","routeId":"worker"}),
    ] {
        assert_eq!(post(patch).await.unwrap().status(), 200);
    }
    let stored = get();
    assert_eq!(stored[2]["id"], "mybox");
    assert_eq!(stored[3]["id"], "test-1-lab");
    let suffix = stored[4]["id"]
        .as_str()
        .unwrap()
        .strip_prefix("test-1-lab-")
        .unwrap();
    assert_eq!(suffix.len(), 6);
    assert!(suffix.bytes().all(|c| c.is_ascii_hexdigit()));
    for bad in [
        "My Box",
        "a/b",
        "-x",
        "opencode",
        "kilo",
        "mybox",
        &"x".repeat(31),
    ] {
        assert_eq!(
            post(json!({"idPrefix":bad})).await.unwrap().status(),
            400,
            "{bad}"
        );
    }
    for patch in [
        json!({"routeId":"unknown"}),
        json!({"kind":"opencode","routeId":"worker"}),
        json!({"kind":"opencode","routes":{"ids":["worker"]}}),
        json!({"id":"mybox","kind":"kilo"}),
    ] {
        assert_eq!(post(patch).await.unwrap().status(), 400);
        assert_eq!(get(), stored);
    }
}

#[tokio::test]
async fn renaming_a_masked_route_preserves_login_and_mcp_dependency_without_echoing_secrets() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(dir.join("vault.key"), [52u8; 32]).unwrap();
    let raw = "http://user:fixture-secret@127.0.0.1:12345/?token=query-secret&view=one";
    let mut s = settings();
    s["providers"] = json!([]);
    s["routes"][1]["url"] = json!(raw);
    s["routes"][1]["token"] = json!("fixture-token");
    s["mcp"] = json!({"enabled":false,"servers":[{"id":"depends","enabled":false,"transport":"http","routeId":"a","url":"https://mcp.example"}]});
    crate::storage::save_settings(dir, s.clone()).unwrap();
    let mut shown = admin_read::public_settings(&s)["routes"][1].clone();
    shown["name"] = json!("Renamed proxy");
    let reply = save(dir, "/admin/routes", &shown);
    assert_eq!(reply.status(), StatusCode::OK);
    let response: Value = serde_json::from_slice(
        &axum::body::to_bytes(reply.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(response["route"], shown);
    for secret in ["fixture-secret", "fixture-token", "query-secret"] {
        assert!(!response.to_string().contains(secret));
    }
    let saved = crate::storage::load_settings(dir).unwrap();
    assert_eq!(saved["routes"][1]["url"], raw);
    assert_eq!(saved["routes"][1]["token"], "fixture-token");
    assert_eq!(saved["routes"][1]["name"], "Renamed proxy");
    for replacement in ["127.0.0.2", "localhost"] {
        let mut edited = shown.clone();
        edited["url"] = json!(
            shown["url"]
                .as_str()
                .unwrap()
                .replace("127.0.0.1", replacement)
        );
        edited["token"] = json!("");
        assert_eq!(
            save(dir, "/admin/routes", &edited).status(),
            StatusCode::BAD_REQUEST
        );
    }
    let refused = save(dir, DELETE, &json!({"id":"a"}));
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(refused.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(body["error"]["message"].as_str().unwrap().contains("MCP"));
    assert_eq!(crate::storage::load_settings(dir).unwrap(), saved);
}
