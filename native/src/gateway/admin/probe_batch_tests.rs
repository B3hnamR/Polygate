use super::*;
use crate::gateway::{
    model_registry::ModelState,
    native_protocol_tests::{Fixture, fixture, fixture_with_pause},
};
use tokio::time::{Duration, sleep, timeout};

fn prepare(f: &Fixture, id: &str, models: &[&str]) {
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    let mut provider = settings["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "oa")
        .unwrap()
        .clone();
    assert!(
        provider["baseUrl"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    provider["id"] = json!(id);
    settings["providers"].as_array_mut().unwrap().push(provider);
    crate::storage::save_settings(&f.state_dir, settings).unwrap();
    for (i, name) in models.iter().enumerate() {
        f.state.models.upsert(ModelRecord {
            id: format!("{id}/{i}"),
            provider_id: id.into(),
            upstream_id: name.to_string(),
            state: if *name == "gone" {
                ModelState::Unavailable
            } else {
                ModelState::Available
            },
            cooldown_until: if *name == "rest" { f64::MAX } else { 0. },
            ..Default::default()
        });
    }
}
async fn start(f: &Fixture, id: &str) -> serde_json::Value {
    let response = handle(&f.state, "/admin/probe/provider", &json!({"id":id})).await;
    assert_eq!(response.status(), 200);
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap()
}
async fn finished(id: &str) -> Value {
    timeout(Duration::from_secs(8), async {
        loop {
            let run = progress()[id].clone();
            if run["running"] == false {
                return run;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn model_checks_count_answers_and_skip_only_resting_models() {
    let f = fixture().await;
    let id = "batch-count";
    prepare(&f, id, &["text", "gone", "text", "rest"]);
    assert_eq!(start(&f, id).await["total"], 3);
    let r = finished(id).await;
    assert_eq!(
        json!([r["done"], r["ok"], r["failed"], r["note"]]),
        json!([3, 2, 1, null]),
        "{r}"
    );
    assert_eq!(f.call_count(), 3);
    prepare(&f, "batch-rest", &["rest"]);
    for (name, status) in [("batch-rest", 400), ("not-configured", 404)] {
        assert_eq!(
            handle(&f.state, "/admin/probe/provider", &json!({"id":name}))
                .await
                .status(),
            status
        );
    }
}
#[tokio::test]
async fn model_only_checks_continue_but_unknown_limits_stop() {
    for (id, models, done, ok, limited) in [
        ("batch-only", ["model-only", "text", "text"], 3, 2, 1),
        (
            "batch-mixed",
            ["model-only", "unknown-limit", "text"],
            2,
            0,
            1,
        ),
        ("batch-global", ["text", "unknown-limit", "text"], 2, 1, 0),
    ] {
        let f = fixture().await;
        prepare(&f, id, &models);
        start(&f, id).await;
        let r = finished(id).await;
        assert_eq!(
            json!([r["done"], r["ok"], r["failed"], r["limited"]]),
            json!([done, ok, done - ok, limited]),
            "{r}"
        );
        let note = r["note"].as_str().unwrap();
        assert_eq!(note.contains("slow down"), done == 2);
        assert_eq!(note.contains("1 model has no allowance"), limited == 1);
        assert_eq!(f.call_count(), done as usize);
    }
}
#[tokio::test]
async fn joining_stopping_and_disabling_a_batch() {
    let (notify, started) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let f = fixture_with_pause(Some((notify, wait))).await;
    let id = "batch-stop";
    prepare(&f, id, &["text", "text", "text"]);
    let first = start(&f, id).await;
    timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(start(&f, id).await, first);
    assert_eq!(
        handle(
            &f.state,
            "/admin/probe/provider",
            &json!({"id":id,"stop":true})
        )
        .await
        .status(),
        200
    );
    release.send(()).unwrap();
    assert_eq!(finished(id).await["note"], "Stopped after 1 of 3");
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    let provider = settings["providers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["id"] == id)
        .unwrap();
    provider["enabled"] = json!(false);
    crate::storage::save_settings(&f.state_dir, settings).unwrap();
    assert_eq!(
        handle(&f.state, "/admin/probe/provider", &json!({"id":id}))
            .await
            .status(),
        400
    );
    assert_eq!(f.call_count(), 1);
}

#[tokio::test]
async fn paused_routes_stop_checks_before_dispatch() {
    let f = fixture().await;
    let id = "batch-paused";
    prepare(&f, id, &["text", "text", "text"]);
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    let provider = settings["providers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["id"] == id)
        .unwrap();
    provider["routes"] = json!({"ids":["direct"],"paused":["direct"],"backups":true});
    crate::storage::save_settings(&f.state_dir, settings).unwrap();
    start(&f, id).await;
    let r = finished(id).await;
    assert_eq!(r["done"], 1);
    assert!(r["note"].as_str().unwrap().contains("paused"), "{r}");
    assert_eq!(f.call_count(), 0);
}

#[tokio::test]
async fn automatic_checks_wait_for_provider_limits_but_not_model_limits() {
    for name in ["model-only", "unknown-limit"] {
        let f = fixture().await;
        let id = format!("scheduled-{name}");
        prepare(&f, &id, &[name, "text"]);
        let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
        let provider = settings["providers"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["id"] == id)
            .unwrap();
        provider["autoCheckMinutes"] = json!(60);
        let mut schedule = Schedule::default();
        let now = super::super::native_keys::now_ms();
        settings["enabled"] = json!(false);
        crate::storage::save_settings(&f.state_dir, settings.clone()).unwrap();
        schedule.tick(&f.state, &settings, || now).await;
        assert_eq!(f.call_count(), 0);
        settings["enabled"] = json!(true);
        crate::storage::save_settings(&f.state_dir, settings.clone()).unwrap();
        schedule.tick(&f.state, &settings, || now).await;
        assert_eq!(f.call_count(), 1);
        assert_eq!(f.last()["model"], name);
        schedule.tick(&f.state, &settings, || now + 60000).await;
        assert_eq!(f.call_count(), if name == "model-only" { 2 } else { 1 });
        schedule.tick(&f.state, &settings, || now + 900000).await;
        assert_eq!(f.call_count(), 2);
        assert_eq!(f.last()["model"], "text");
    }
}
#[test]
fn oldest_check_first_and_legacy_opt_in_never_enables_kilo() {
    let now = 30_000_000;
    let models: Vec<_> = [("old", 7200000), ("recent", 60000), ("gone", 9000000)]
        .into_iter()
        .map(|(id, age)| ModelRecord {
            id: id.into(),
            provider_id: "p".into(),
            checked_at: now - age,
            state: if id == "gone" {
                ModelState::Unavailable
            } else {
                ModelState::Available
            },
            ..Default::default()
        })
        .collect();
    let mut p = json!({"id":"p","kind":"openai"});
    let legacy = json!({"autoProbe":true,"refreshMinutes":60});
    let mut attempts = HashMap::new();
    let next = |p: &Value, s: &Value, a: &HashMap<String, u64>| {
        due(p, s, models.clone(), now, a).map(|m| m.id)
    };
    assert!(next(&p, &json!({}), &attempts).is_none());
    assert_eq!(next(&p, &legacy, &attempts).unwrap(), "gone");
    p["kind"] = json!("kilo");
    assert!(next(&p, &legacy, &attempts).is_none());
    p["autoCheckMinutes"] = json!(360);
    assert!(next(&p, &legacy, &attempts).is_none());
    assert!(
        due(
            &p,
            &legacy,
            vec![ModelRecord {
                provider_id: "p".into(),
                ..Default::default()
            }],
            now,
            &attempts
        )
        .is_some()
    );
    p["autoCheckMinutes"] = json!(60);
    for id in ["gone", "old"] {
        assert_eq!(next(&p, &json!({}), &attempts).unwrap(), id);
        attempts.insert(id.to_owned(), now);
    }
    assert!(next(&p, &legacy, &attempts).is_none());
    p["autoCheckMinutes"] = json!(0);
    p["kind"] = json!("openai");
    assert!(next(&p, &legacy, &HashMap::new()).is_none());
}

#[tokio::test]
async fn dashboard_checks_save_pins_interval_and_visible_stop_state() {
    let (notify, started) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let f = fixture_with_pause(Some((notify, wait))).await;
    let id = "batch-admin";
    prepare(&f, id, &["text"]);
    let post = |path: &str, body: Value| {
        f.client
            .post(format!("{}{path}", f.base))
            .bearer_auth("synthetic")
            .json(&body)
            .send()
    };
    let config = || {
        crate::storage::load_settings(&f.state_dir).unwrap()["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };
    let mut p = config();
    p["name"] = json!("Batch admin");
    p["routes"] = json!({"ids":["direct"],"paused":["direct","unlisted"]});
    p["autoCheckMinutes"] = json!(360);
    let response = post("/admin/providers", p.clone()).await.unwrap();
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
    assert_eq!(config()["routes"]["paused"], json!(["direct"]));
    p["routes"] = json!({"ids":["direct"]});
    p.as_object_mut().unwrap().remove("autoCheckMinutes");
    assert_eq!(
        post("/admin/providers", p.clone()).await.unwrap().status(),
        200
    );
    assert!(config()["routes"].get("paused").is_none());
    assert_eq!(config()["autoCheckMinutes"], 360);
    p["autoCheckMinutes"] = json!(7);
    assert_eq!(post("/admin/providers", p).await.unwrap().status(), 400);
    assert_eq!(config()["autoCheckMinutes"], 360);
    let path = "/admin/probe/provider";
    let response = post(path, json!({"id":id})).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.json::<Value>().await.unwrap()["total"], 1);
    timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    let dashboard = f
        .client
        .get(format!("{}/admin/state", f.base))
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(dashboard["checks"][id]["running"], true);
    assert_eq!(
        post(path, json!({"id":id,"stop":true}))
            .await
            .unwrap()
            .status(),
        200
    );
    release.send(()).unwrap();
    finished(id).await;
    assert_eq!(
        post(path, json!({"id":"nobody"})).await.unwrap().status(),
        404
    );
}

#[tokio::test]
async fn busy_probe_leaves_model_unchecked_and_does_not_dispatch_after_disable() {
    let f = fixture().await;
    prepare(&f, "busy-check", &["text"]);
    let mut model = f.state.models.get("busy-check/0").unwrap();
    model.state = ModelState::Unchecked;
    f.state.models.upsert(model);
    let model = f.state.models.get("busy-check/0").unwrap();
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    settings["maxConcurrent"] = json!(1);
    settings["maxQueue"] = json!(0);
    crate::storage::save_settings(&f.state_dir, settings.clone()).unwrap();
    let key = crate::gateway::native_keys::ClientKey::read(&json!({"id":"hold"}));
    let hold = f
        .state
        .keys
        .admit(&key, &settings, Duration::from_secs(1))
        .await
        .ok()
        .unwrap();
    let result = probe_single_model(&f.state, &model, &settings, None).await;
    assert_eq!(result["queueError"], true, "{result}");
    assert!(result["summary"].as_str().unwrap().contains("queue"));
    let unchecked = f.state.models.get(&model.id).unwrap();
    assert_eq!(unchecked.state, ModelState::Unchecked);
    assert_eq!(unchecked.fail_count, 0);
    assert_eq!(f.call_count(), 0);

    settings["maxQueue"] = json!(1);
    let queued = probe_single_model(&f.state, &model, &settings, None);
    let disable = async {
        while f.state.keys.counts().1 == 0 {
            tokio::task::yield_now().await;
        }
        let mut disabled = settings.clone();
        disabled["enabled"] = json!(false);
        crate::storage::save_settings(&f.state_dir, disabled).unwrap();
        drop(hold);
    };
    let (result, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(queued, disable)
    })
    .await
    .unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(f.call_count(), 0);
    assert_eq!(f.state.keys.counts(), (0, 0));
    crate::storage::save_settings(&f.state_dir, settings.clone()).unwrap();
    let result = probe_single_model(&f.state, &model, &settings, None).await;
    assert_eq!(result["state"], "available", "{result}");
    assert_eq!(f.call_count(), 1);
}

#[tokio::test]
async fn queued_probe_skips_a_new_cooldown_without_sending() {
    let f = fixture().await;
    prepare(&f, "cooling", &["text"]);
    let model = f.state.models.get("cooling/0").unwrap();
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    settings["maxConcurrent"] = json!(1);
    settings["maxQueue"] = json!(1);
    let key = crate::gateway::native_keys::ClientKey::read(&json!({"id":"hold"}));
    let hold = f
        .state
        .keys
        .admit(&key, &settings, Duration::from_secs(1))
        .await
        .ok()
        .unwrap();
    let queued = probe_single_model(&f.state, &model, &settings, None);
    let cool = async {
        while f.state.keys.counts().1 == 0 {
            tokio::task::yield_now().await;
        }
        let now = crate::gateway::native_keys::now_ms();
        f.state.models.record_attempt(
            &model.id,
            model.revision,
            429,
            1,
            Some("limited".into()),
            now,
            true,
            60000,
            0.,
            now,
        );
        drop(hold);
    };
    let (result, ()) = timeout(Duration::from_secs(5), async { tokio::join!(queued, cool) })
        .await
        .unwrap();
    assert_eq!(result["skipped"], true);
    assert_eq!(f.call_count(), 0);
    assert_eq!(
        f.state.models.get(&model.id).unwrap().state,
        ModelState::Cooldown
    );
}

#[tokio::test]
async fn dashboard_disconnect_releases_single_probe_and_preserves_detached_checks() {
    use tokio::{io::AsyncWriteExt, net::TcpStream};
    let (notify, started) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let f = fixture_with_pause(Some((notify, wait))).await;
    prepare(&f, "drop-single", &["text"]);
    prepare(&f, "keep-batch", &["text"]);
    let addr = f.base.strip_prefix("http://").unwrap();
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let body = json!({"id":"drop-single/0"}).to_string();
    let request = format!(
        "POST /admin/probe HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer synthetic\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(f.state.keys.counts(), (1, 0));
    let post = |path: &str, id: &str| {
        f.client
            .post(format!("{}{path}", f.base))
            .bearer_auth("synthetic")
            .json(&json!({"id":id}))
            .send()
    };
    let accepted = post("/admin/probe/provider", "keep-batch").await.unwrap();
    assert_eq!(accepted.status(), 200);
    drop(accepted);
    drop(socket);
    timeout(Duration::from_secs(3), async {
        while f.state.keys.counts() != (0, 0) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("abandoned probe held a request slot");
    let _ = release.send(());
    assert_eq!(finished("keep-batch").await["ok"], 1);
    let row = || f.state.models.get("drop-single/0").unwrap();
    assert_eq!(row().checked_at, 0);
    let reply = post("/admin/probe", "drop-single/0").await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.json::<Value>().await.unwrap()["ok"], true);
    assert_eq!(row().state, ModelState::Available);
    assert_eq!(f.state.keys.counts(), (0, 0));
}
