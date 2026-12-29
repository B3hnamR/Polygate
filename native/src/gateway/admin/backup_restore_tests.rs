use super::super::{
    backup_service,
    native_keys::ClientKey,
    native_protocol_tests::{fixture, Fixture},
};
use serde_json::{json, Value};
use std::time::Duration;

const PASS: &str = "a long test passphrase";
async fn post(f: &Fixture, op: &str, data: Value) -> (u16, Value) {
    let r = f
        .client
        .post(format!("{}/admin/backup/{op}", f.base))
        .bearer_auth("synthetic")
        .json(&data)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap())
}

#[tokio::test]
async fn backup_replaces_routes_preserves_current_password_and_restores_admission_limits() {
    let f = fixture().await;
    let root = &f.state_dir;
    crate::storage::update_settings(root, |s| {
        s["admin"] = json!({"password":{"hash":"old-hash"},"epoch":1});
        s["routes"].as_array_mut().unwrap().push(
            json!({"id":"was","kind":"relay","url":"https://was.invalid","token":"old-secret"}),
        );
        s["maxConcurrent"] = json!(2);
        s["maxQueue"] = json!(7);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let (status, backup) = post(&f, "export", json!({"passphrase":PASS})).await;
    assert_eq!(status, 200);
    crate::storage::update_settings(root, |s| {
        s["admin"] = json!({"password":{"hash":"new-hash"},"epoch":2});
        s["routes"][1]["id"] = json!("later");
        s["maxConcurrent"] = json!(9);
        s["maxQueue"] = json!(20);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let before = crate::storage::load_settings(root).unwrap();
    f.keys.resize(&before);
    let restore = |pass: &str| {
        post(
            &f,
            "restore",
            json!({"content":backup["content"],"passphrase":pass}),
        )
    };
    assert_eq!(restore("wrong password").await.0, 400);
    assert_eq!(crate::storage::load_settings(root).unwrap(), before);
    let (status, response) = restore(PASS).await;
    assert_eq!(status, 200, "{response}");
    let kept = response["kept"].as_str().unwrap();
    assert!(kept.starts_with("settings.vault.before-restore-") && root.join(kept).is_file());
    let saved = crate::storage::load_settings(root).unwrap();
    assert_eq!(saved["admin"], before["admin"]);
    assert_eq!(saved["routes"][1]["id"], "was");
    assert!(!saved["routes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "later"));
    assert_eq!(saved["maxConcurrent"], 2);
    assert_eq!(saved["maxQueue"], 7);
    let key = ClientKey::read(&saved["keys"][0]);
    let admit = || f.keys.admit(&key, &saved, Duration::from_secs(5));
    let active = [admit().await.unwrap(), admit().await.unwrap()];
    let mut queued = Vec::new();
    for _ in 0..7 {
        let mut next = Box::pin(admit());
        tokio::select! {
            biased;
            _=&mut next=>panic!("expected a waiting request"),
            _=tokio::task::yield_now()=>{}
        }
        queued.push(next);
    }
    assert_eq!(f.keys.counts(), (2, 7));
    assert_eq!(admit().await.err().unwrap().kind, "queue_full");
    drop((queued, active));
    assert_eq!(f.keys.counts(), (0, 0));
}

#[tokio::test]
async fn forbidden_backup_properties_leave_the_profile_and_vault_unchanged() {
    let f = fixture().await;
    let root = &f.state_dir;
    let file = root.join("settings.vault");
    let before = crate::storage::load_settings(root).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let files = || {
        std::fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let names = files();
    for providers in [before["providers"].clone(), json!([])] {
        let mut invalid = before.clone();
        invalid["providers"] = providers;
        invalid["__proto__"] = json!({"mcp":{"enabled":true}});
        let sealed = backup_service::create_backup(&invalid, PASS, "test").unwrap();
        assert_eq!(
            post(
                &f,
                "restore",
                json!({"content":sealed["content"],"passphrase":PASS})
            )
            .await
            .0,
            400
        );
        assert_eq!(crate::storage::load_settings(root).unwrap(), before);
        assert_eq!(files(), names);
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn remote_restore_keeps_local_programs_and_rejects_machine_setting_injection() {
    let old = json!({"warp":{"helperPath":"current"},"mcp":{"servers":[{"id":"local","name":"here","transport":"stdio","command":"present"}]}});
    let source = json!({"admin":{"epoch":8},"https":{"enabled":true},"warp":{"helperPath":"different"},
    "mcp":{"servers":[
        {"id":"import","name":"import","transport":"stdio","command":"fixture"},
        {"id":"remote","name":"remote","transport":"http","url":"https://example.invalid","command":"ignored"},
        {"id":"local","name":"collision","transport":"sse"},
        {"id":"other","name":"here","transport":"sse"}
    ]}});
    for manager in [false, true] {
        let mut next = source.clone();
        super::super::backup_access::preserve_local(&mut next, &old, manager);
        assert!(next.get("admin").is_none() && next.get("https").is_none());
        if manager {
            assert_eq!(next["mcp"], source["mcp"]);
            assert_eq!(next["warp"]["helperPath"], "different");
        } else {
            assert_eq!(next["warp"]["helperPath"], "current");
            let list = next["mcp"]["servers"].as_array().unwrap();
            assert_eq!(list.len(), 2);
            assert_eq!(list[0]["id"], "remote");
            assert!(list[0].get("command").is_none());
            assert_eq!(list[1], old["mcp"]["servers"][0]);
        }
    }
}

#[cfg(not(feature = "desktop"))]
#[tokio::test]
async fn server_cookie_requires_fresh_password_for_both_backup_actions() {
    let f = fixture().await;
    let client = reqwest::Client::new();
    let login = client
        .post(format!("{}/admin/login", f.base))
        .json(&json!({"password":"synthetic"}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 200);
    let cookie = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let call = |op: &str, data: Value| {
        client
            .post(format!("{}/admin/backup/{op}", f.base))
            .header("cookie", cookie)
            .json(&data)
            .send()
    };
    for password in ["", "wrong"] {
        let r = call("export", json!({"password":password,"passphrase":PASS}))
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        assert!(r.text().await.unwrap().contains("dashboard password"));
    }
    let export = call("export", json!({"password":"synthetic","passphrase":PASS}))
        .await
        .unwrap();
    assert_eq!(export.status(), 200);
    let backup: Value = export.json().await.unwrap();
    assert!(backup["content"]
        .as_str()
        .unwrap()
        .contains("polygate-backup"));
    let restore = call(
        "restore",
        json!({"content":backup["content"],"passphrase":PASS}),
    )
    .await
    .unwrap();
    assert_eq!(restore.status(), 403);
    let restore = call(
        "restore",
        json!({"password":"synthetic","content":backup["content"],"passphrase":PASS}),
    )
    .await
    .unwrap();
    assert_eq!(restore.status(), 200);
}

#[tokio::test]
async fn restored_idle_surfshark_stays_selected_without_dispatching_direct() {
    let _guard = super::super::native_route_dispatch_tests::VPN_TEST_LOCK
        .lock()
        .await;
    let f = fixture().await;
    let root = &f.state_dir;
    let mut source = crate::storage::load_settings(root).unwrap();
    source["routes"].as_array_mut().unwrap().push(json!({
        "id":"surfshark","kind":"proxy","url":"surfshark://local","enabled":true,"managed":true
    }));
    source["routeId"] = json!("surfshark");
    source["previousRouteId"] = json!("direct");
    source["allowDirect"] = json!(false);
    source["rotate"] = json!(false);
    source["surfshark"] = json!({"enabled":true,"autoStart":false,"regions":["de-fra"]});
    let sealed = backup_service::create_backup(&source, PASS, "test").unwrap();
    assert_eq!(
        post(
            &f,
            "restore",
            json!({"content":sealed["content"],"passphrase":PASS})
        )
        .await
        .0,
        200
    );
    for repeat in 0..2 {
        let saved = crate::storage::load_settings(root).unwrap();
        assert_eq!(saved["routeId"], "surfshark");
        let status = super::super::native_surfshark::status(&saved);
        assert_eq!(status["route"]["enabled"], false);
        assert_eq!(status["route"]["inUse"], true);
        assert_eq!(status["running"], false);
        let (code, _) = f
            .send(
                "/v1/chat/completions",
                json!({"model":"oa/text","messages":[{"role":"user","content":"hi"}]}),
            )
            .await;
        assert_eq!(code, 503);
        assert_eq!(f.call_count(), 0);
        if repeat == 0 {
            // No private key and no server records. Preflight cannot start a helper.
            assert!(saved.pointer("/surfshark/privateKey").is_none());
            let (code, response) = f
                .client
                .post(format!("{}/admin/surfshark/connect", f.base))
                .bearer_auth("synthetic")
                .json(&json!({}))
                .send()
                .await
                .map(|r| (r.status(), r))
                .unwrap();
            assert!(matches!(code.as_u16(), 400 | 503));
            let message = response.text().await.unwrap();
            assert!(
                message.contains("key pair") || message.contains("WireGuard client"),
                "{message}"
            );
        }
    }
}

#[test]
fn restore_validates_mcp_identities_and_keeps_local_programs_for_old_backups() {
    let source = json!({"providers":[],"keys":[],"routes":[{"id":"direct"}]});
    let open = |s: &Value| {
        let blob = backup_service::create_backup(s, PASS, "test").unwrap();
        backup_service::open_backup(blob["content"].as_str().unwrap(), PASS)
    };
    let local = json!({"id":"local","name":"local","enabled":false,"transport":"stdio","command":"must-not-run"});
    let current = json!({"mcp":{"enabled":false,"builtin":true,"servers":[local]}});
    let mut previous = open(&source).unwrap();
    super::super::backup_access::preserve_local(&mut previous, &current, false);
    assert_eq!(previous["mcp"]["servers"], json!([local]));
    let mut invalid = source.clone();
    for hub in [
        Value::Null,
        json!({"servers":{}}),
        json!({"servers":[null]}),
        json!({"servers":[{"id":"s","name":"s","transport":"unknown"}]}),
        json!({"servers":[local,local]}),
    ] {
        invalid["mcp"] = hub;
        assert_eq!(backup_service::validated_settings(invalid.clone()), Err("invalid_mcp"));
    }
    invalid["mcp"] = json!({"enabled":true});
    assert_eq!(backup_service::validated_settings(invalid.clone()).unwrap()["mcp"], invalid["mcp"]);
    invalid["routes"] = json!([{"id":"direct"},{"id":"direct"}]);
    assert_eq!(backup_service::validated_settings(invalid), Err("duplicate_ids"));
}
