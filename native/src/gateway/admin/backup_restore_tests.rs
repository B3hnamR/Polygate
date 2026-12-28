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
