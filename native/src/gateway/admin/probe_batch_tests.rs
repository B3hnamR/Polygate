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
