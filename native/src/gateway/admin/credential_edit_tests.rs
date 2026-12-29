use super::*;

#[test]
fn edits_keep_explicit_pins_but_never_carry_credentials_to_other_hosts() {
    let mut s = json!({"routes":[{"id":"direct","kind":"direct","enabled":true}],"providers":[]});
    let route=upsert_route(&mut s,json!({"name":"Example","kind":"proxy","url":"http://user:pw@203.0.113.10:8080","token":"fixture"}).as_object().unwrap()).unwrap();
    let provider=upsert_provider(&mut s,json!({"name":"Editable","idPrefix":"editable","kind":"openai","baseUrl":"http://127.0.0.1:9/v1","apiKey":"first","routes":{"ids":["direct"]}}).as_object().unwrap()).unwrap();
    assert_eq!(provider["id"], "editable");
    let before = s.clone();
    for masked in [true, false] {
        let mut r = json!({"id":route["id"],"url":"http://203.0.113.99:8080"});
        let mut p = json!({"id":"editable","baseUrl":"http://203.0.113.5/v1"});
        if masked {
            r["token"] = json!(MASK);
            p["apiKey"] = json!(MASK);
        }
        assert!(
            upsert_route(&mut s, r.as_object().unwrap())
                .unwrap_err()
                .contains("Enter the access token again")
        );
        assert!(
            upsert_provider(&mut s, p.as_object().unwrap())
                .unwrap_err()
                .contains("Enter the API key again")
        );
        assert_eq!(s, before);
    }
    let mut edit = json!({"id":"editable","name":"Renamed","kind":"openai","enabled":true,"baseUrl":"http://127.0.0.1:9/v1","models":["a","b"],"routeId":"direct","routes":{"ids":["direct"],"spread":false,"backups":false},"apiKey":MASK});
    let saved = upsert_provider(&mut s, edit.as_object().unwrap()).unwrap();
    assert_eq!(saved["name"], "Renamed");
    assert_eq!(saved["apiKey"], "first");
    assert_eq!(saved["models"], json!(["a", "b"]));
    assert_eq!(saved["routes"]["ids"], json!(["direct"]));
    edit["baseUrl"] = json!("http://127.0.0.1:9/v2");
    edit["apiKey"] = json!("second");
    let saved = upsert_provider(&mut s, edit.as_object().unwrap()).unwrap();
    assert_eq!(saved["apiKey"], "second");
    assert_eq!(saved["baseUrl"], edit["baseUrl"]);
    assert_eq!(saved["id"], "editable");
}

#[tokio::test]
async fn key_deletion_revokes_live_and_saved_mcp_grants_without_disabling_open_servers() {
    use crate::gateway::{native_admin_routes, native_mcp_http};
    let (dir, state, _, mut settings) = native_mcp_http::tests::fixture().await;
    settings["keys"] = json!([{"id":"k1","value":"pg-fixture"},{"id":"extra","value":"pg-extra"}]);
    let mut servers = vec![];
    for (id, keys) in [
        ("fs", vec!["extra"]),
        ("other", vec!["k1", "extra"]),
        ("open", vec![]),
    ] {
        let mut server = state.mcp.server_entry("fs").unwrap();
        server.id = id.into();
        server.keys = keys.into_iter().map(str::to_string).collect();
        servers.push(json!(server));
        state.mcp.upsert_server(server);
    }
    settings["mcp"] = json!({"builtin":true,"builtinKeys":[],"servers":servers});
    crate::storage::save_settings(dir.path(), settings).unwrap();
    let reply = native_admin_routes::try_handle(
        &state,
        &axum::http::Method::POST,
        "/admin/keys/delete",
        axum::body::Body::from(json!({"id":"extra"}).to_string()),
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), 200);
    let saved = crate::storage::load_settings(dir.path()).unwrap();
    let rows = &saved["mcp"]["servers"];
    assert_eq!(saved["mcp"]["builtin"], true);
    assert!(rows[0].get("keys").is_none());
    assert_eq!(rows[0]["enabled"], false);
    assert_eq!(rows[1]["keys"], json!(["k1"]));
    assert_eq!(rows[2]["enabled"], true);
    for (id, enabled) in [("fs", false), ("other", true), ("open", true)] {
        let entry = state.mcp.server_entry(id).unwrap();
        assert_eq!(entry.enabled, enabled);
        assert!(!entry.keys.iter().any(|k| k == "extra"));
    }
}
