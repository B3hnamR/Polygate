use super::*;

// Hold a real admission slot until the HTTP request is parked, then edit
// the vault. No sleeps, mocked queue or outbound provider calls.
#[tokio::test]
async fn queued_edits_are_revalidated_before_dispatch_without_double_counting() {
    for change in [
        "disable",
        "delete",
        "expiry",
        "regenerate",
        "scope",
        "budget",
        "tpm",
        "pause",
        "auto",
    ] {
        let f = fixture().await;
        set(&f, json!({"limit":1,"rpm":1}));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-api-key", SECRET.parse().unwrap());
        let key = f.keys.authorize(&f.state_dir, &headers, false).unwrap();
        let held = f
            .keys
            .admit(&key, &json!({}), Duration::from_secs(30))
            .await
            .unwrap();
        let edit = async {
            while f.keys.counts() != (1, 1) {
                tokio::task::yield_now().await;
            }
            assert_eq!(f.call_count(), 0);
            let mut view = crate::storage::load_settings(&f.state_dir).unwrap();
            f.keys.overlay(&mut view);
            assert_eq!(view["keys"][0]["requests"], 1);
            if matches!(change, "tpm" | "budget") {
                f.keys
                    .reserve(&f.state_dir, &key, ("oa/text", "text"), 1, None)
                    .unwrap()
                    .settle(1);
            }
            crate::storage::update_settings(&f.state_dir, |settings| {
                let k = &mut settings["keys"][0];
                match change {
                    "disable" => k["enabled"] = json!(false),
                    "delete" => settings["keys"] = json!([]),
                    "expiry" => k["expiresAt"] = json!(1),
                    "regenerate" => k["value"] = json!("rotated"),
                    "scope" => k["models"] = json!(["oa/tool"]),
                    "budget" | "tpm" => k[change] = json!(1),
                    "pause" => settings["enabled"] = json!(false),
                    "auto" => k["models"] = json!(["oa/text"]),
                    _ => unreachable!(),
                }
                Ok::<_, ()>(())
            })
            .unwrap()
            .unwrap();
            drop(held);
        };
        let request = chat(
            if change == "auto" { "auto" } else { "oa/text" },
            json!({"max_tokens":20}),
        );
        let race = async { tokio::join!(f.send(CHAT, request), edit) };
        let ((code, body), ()) = tokio::time::timeout(Duration::from_secs(10), race)
            .await
            .unwrap_or_else(|_| panic!("queue stalled: {change}"));
        assert_eq!(f.keys.counts(), (0, 0), "{change}");
        let mut view = json!({"keys":[{"id":"k"}]});
        f.keys.overlay(&mut view);
        assert_eq!(view["keys"][0]["requests"], 1, "{change}");
        if change == "auto" {
            assert_eq!(code, 200, "{body}");
            assert_eq!(f.call_count(), 1);
            assert_eq!(f.last()["model"], "text");
        } else {
            assert!(code >= 400, "{change}: {body}");
            assert_eq!(f.call_count(), 0, "{change}");
        }
    }
}

#[tokio::test]
async fn cancelling_one_waiter_leaves_the_other_key_active() {
    let gate = KeyGate::default();
    let settings = json!({"maxConcurrent":2,"maxQueue":2});
    let key = |id: &str| ClientKey::read(&json!({"id":id,"limit":1,"enabled":true}));
    let a = key("a");
    let b = key("b");
    let timeout = Duration::from_secs(5);
    let first = gate.admit(&a, &settings, timeout).await.unwrap();
    let mut pending = Box::pin(gate.admit(&a, &settings, timeout));
    tokio::select! {
        biased;
        _=&mut pending=>panic!("second call bypassed the per-key limit"),
        _=tokio::task::yield_now()=>{}
    }
    let other = gate.admit(&b, &settings, timeout).await.unwrap();
    assert_eq!(gate.counts(), (2, 1));
    drop(pending);
    assert_eq!(gate.counts(), (2, 0));
    drop((first, other));
    assert_eq!(gate.counts(), (0, 0));
}

#[tokio::test]
async fn unlimited_gateway_and_key_admit_fifty_without_waiters() {
    let gate = KeyGate::default();
    let key = ClientKey::read(&json!({"id":"k","enabled":true,"limit":0}));
    let settings = json!({"maxConcurrent":0,"maxQueue":0});
    let mut holds = Vec::new();
    for _ in 0..50 {
        holds.push(
            gate.admit(&key, &settings, Duration::from_secs(1))
                .await
                .unwrap(),
        );
    }
    assert_eq!(gate.counts(), (50, 0));
    drop(holds);
    assert_eq!(gate.counts(), (0, 0));
}

#[tokio::test]
async fn full_queue_rejects_global_and_per_key_excess_independently() {
    for (global, limit) in [(0, 1), (1, 0)] {
        let gate = KeyGate::default();
        let key = |id| ClientKey::read(&json!({"id":id,"limit":limit,"enabled":true}));
        let settings = json!({"maxConcurrent":global,"maxQueue":0});
        let timeout = Duration::from_secs(1);
        let held = gate.admit(&key("a"), &settings, timeout).await.unwrap();
        let refusal = gate
            .admit(&key("a"), &settings, timeout)
            .await
            .err()
            .unwrap();
        assert_eq!(refusal.kind, "queue_full");
        let other = gate.admit(&key("b"), &settings, timeout).await;
        assert_eq!(other.is_ok(), global == 0);
        drop((held, other));
        assert_eq!(gate.counts(), (0, 0));
    }
}

#[test]
fn legacy_concurrency_defaults_migrate_once_and_keep_explicit_choices() {
    for (before, after) in [(4, 0), (12, 12)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("vault.key"), [0x55u8; 32]).unwrap();
        crate::storage::save_settings(
            root,
            json!({"providers":[],"maxConcurrent":before,
            "keys":[{"id":"a","limit":4},{"id":"b","limit":12}]}),
        )
        .unwrap();
        crate::gateway::native_keys::prepare(root).unwrap();
        let mut saved = crate::storage::load_settings(root).unwrap();
        assert_eq!(saved["maxConcurrent"], after);
        assert_eq!(saved["keys"][0]["limit"], 0);
        assert_eq!(saved["keys"][1]["limit"], 12);
        assert_eq!(saved["noLimitDefaults"], true);
        saved["maxConcurrent"] = json!(4);
        saved["keys"][0]["limit"] = json!(4);
        crate::storage::save_settings(root, saved).unwrap();
        crate::gateway::native_keys::prepare(root).unwrap();
        let again = crate::storage::load_settings(root).unwrap();
        assert_eq!(again["maxConcurrent"], 4);
        assert_eq!(again["keys"][0]["limit"], 4);
    }
}

#[tokio::test]
async fn dashboard_defaults_match_admission_and_inference_without_overriding_saved_values() {
    let f = fixture().await;
    for (saved, concurrency, cooldowns) in [(false, 0, false), (true, 8, true)] {
        crate::storage::update_settings(&f.state_dir, |s| {
            if saved {
                s["enabled"] = json!(false);
            } else {
                s.as_object_mut().unwrap().remove("enabled");
            }
            Ok::<_, ()>(())
        }).unwrap().unwrap();
        if saved {
            crate::storage::update_settings(&f.state_dir, |s| {
                s["maxConcurrent"] = json!(concurrency);
                s["cooldowns"] = json!(cooldowns);
                Ok::<_, ()>(())
            })
            .unwrap()
            .unwrap();
        }
        let state = f
            .client
            .get(format!("{}/admin/state", f.base))
            .bearer_auth("synthetic")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(state["settings"]["enabled"], !saved);
        assert_eq!(state["settings"]["maxConcurrent"], concurrency);
        assert_eq!(state["settings"]["cooldowns"], cooldowns);
    }
}
