use super::{native_protocol_tests::fixture, native_warp};
use serde_json::{Value, json};
#[tokio::test]
async fn warp_endpoint_split_and_port_commit_as_one_change() {
    let f = fixture().await;
    let root = &f.state.backend.state_dir;
    let saved = || crate::storage::load_settings(root).unwrap();
    let mut initial = saved();
    initial["warp"] = json!({"engine":"embedded","pool":1,"endpoint":"","split":"auto"});
    initial["warpProxyPort"] = json!(40000);
    initial["routes"] = json!([]);
    crate::storage::save_settings(root, initial).unwrap();
    let before = saved();
    let post = |v: Value| {
        f.client
            .post(format!("{}/admin/warp/settings", f.base))
            .bearer_auth("synthetic")
            .json(&v)
            .send()
    };
    for bad in [
        "example.com",
        "[2606:4700::1]",
        "1.2.3",
        "1.2.3.4:443",
        "not an endpoint!",
    ] {
        let resp = post(json!({"endpoint":bad,"port":40001,"pool":3}))
            .await
            .unwrap();
        assert_eq!(resp.status(), 400);
        assert!(resp.text().await.unwrap().contains("IPv4"));
        assert_eq!(saved(), before);
    }
    for patch in [
        json!({"split":"sometimes"}),
        json!({"engine":"sidecar"}),
        json!({"port":80}),
        json!({"port":65536}),
        json!({"port":null}),
    ] {
        assert_eq!(post(patch).await.unwrap().status(), 400);
        assert_eq!(saved(), before);
    }
    let info = post(json!({"endpoint":"162.159.198.2","split":"off","autoStart":true}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(info["config"]["endpoint"], "162.159.198.2");
    assert_eq!(info["config"]["split"], "off");
    assert_eq!(saved()["routes"], json!([]));
    let mut current = saved();
    current["routes"] = json!([{"id":"warp","kind":"warp","managed":true,"enabled":false,"url":"socks5://127.0.0.1:40000"}]);
    crate::storage::save_settings(root, current).unwrap();
    let ok = post(json!({"port":40001,"endpoint":"","split":"auto"}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(ok["config"]["endpoint"], "");
    assert_eq!(ok["config"]["split"], "auto");
    assert_eq!(saved()["warpProxyPort"], 40001);
    assert_eq!(saved()["routes"][0]["url"], "socks5://127.0.0.1:40001");
    assert_eq!(saved()["routes"][0]["enabled"], false);
    assert_eq!(post(json!({"port":80})).await.unwrap().status(), 400);
    assert_eq!(saved()["warpProxyPort"], 40001);
}
#[tokio::test]
async fn warp_helper_paths_require_manager_or_desktop_and_status_matches() {
    let f = fixture().await;
    let path = f.state.backend.state_dir.join("fixture-helper");
    std::fs::write(&path, "never run").unwrap();
    let body = json!({"helperPath":path});
    let set = |val: Value| {
        f.client
            .post(format!("{}/admin/warp/settings", f.base))
            .bearer_auth("synthetic")
            .json(&val)
            .send()
    };
    let configured = set(body.clone())
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(configured["canSetHelper"], true);
    assert_eq!(configured["config"]["helperPath"], body["helperPath"]);
    let info = f
        .client
        .get(format!("{}/admin/warp/status", f.base))
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(info["canSetHelper"], true);
    for edit in [body, json!({"pool":2})] {
        assert_eq!(native_warp::apply_settings(&f.state, edit).0, 200);
    }
    if !cfg!(feature = "desktop") {
        let (status, result) = native_warp::apply_settings(&f.state, json!({"helperPath":""}));
        assert_eq!(status, 400);
        assert!(result["error"].as_str().unwrap().contains("admin token"));
        assert_eq!(native_warp::status(&json!({}))["canSetHelper"], false);
    }
    let clear = set(json!({"helperPath":""}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(clear["config"]["helperPath"], "");
    assert_eq!(clear["canSetHelper"], true);
    let old = native_warp::status(
        &json!({"warp":{"engine":"sidecar","host":"legacy","wireproxyPath":"old"}}),
    );
    assert_eq!(old["engine"], "embedded");
    assert_eq!(old["helper"]["kind"], "usque");
    assert_eq!(old["install"]["kind"], "usque");
    assert!(old["config"].get("wireproxyPath").is_none());
    assert!(old["config"].get("host").is_none());
    assert_eq!(
        set(json!({"engine":"sidecar"})).await.unwrap().status(),
        400
    );
    let mut saved = crate::storage::load_settings(&f.state.backend.state_dir).unwrap();
    saved["warp"]["engine"] = json!("disabled");
    crate::storage::save_settings(&f.state.backend.state_dir, saved.clone()).unwrap();
    assert_eq!(native_warp::status(&saved)["engine"], "disabled");
    let (code, body) = native_warp::connect(&f.state, false).await;
    assert_eq!(code, 400);
    assert!(body["error"].as_str().unwrap().contains("turned off"));
}

#[tokio::test]
async fn warp_preflight_rejects_missing_directory_and_non_executable_helpers() {
    use super::native_warp::resolve_usque;
    let (dir, state, _, _) = super::native_mcp_http::tests::fixture().await;
    let file = dir.path().join("usque fake");
    assert!(resolve_usque(dir.path().to_str()).is_err());
    let mut saved = crate::storage::load_settings(dir.path()).unwrap();
    saved["warp"] = json!({"engine":"embedded","helperPath":file});
    crate::storage::save_settings(dir.path(), saved.clone()).unwrap();
    for fresh in [true, false] {
        let (status, doc) = tokio::time::timeout(
            std::time::Duration::from_millis(2500),
            native_warp::connect(&state, fresh),
        )
        .await
        .unwrap();
        assert_eq!(status, 503);
        assert!(
            doc["error"]
                .as_str()
                .unwrap()
                .contains("WARP helper is not installed")
        );
        assert!(!dir.path().join("warp").exists());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&file, b"never executed").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let problem = resolve_usque(file.to_str()).unwrap_err();
        assert!(
            problem.contains("cannot be run")
                && problem.contains("chmod +x")
                && problem.contains("usque fake")
        );
        let info = native_warp::status(&saved);
        assert_eq!(info["helper"]["installed"], false);
        assert_eq!(info["install"]["note"], problem);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(resolve_usque(file.to_str()).unwrap(), file);
    }
}
