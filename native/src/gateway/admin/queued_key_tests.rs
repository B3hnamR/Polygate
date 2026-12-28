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
