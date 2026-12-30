use super::*;

fn entry(id: &str) -> ModelRecord {
    ModelRecord {
        id: id.into(),
        provider_id: "test".into(),
        upstream_id: "up".into(),
        ..Default::default()
    }
}

fn limited(reg: &ModelRegistry, row: &ModelRecord) {
    reg.record_attempt(
        &row.id,
        row.revision,
        429,
        5,
        Some("limited".into()),
        100,
        true,
        900000,
        0.,
        200,
    );
}

#[test]
fn concurrent_model_outcomes_increment_once_each_without_crossing_models() {
    let reg = ModelRegistry::default();
    reg.replace_catalog("test", vec![entry("a"), entry("b")]);
    let a = reg.get("a").unwrap();
    let b = reg.get("b").unwrap();
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let other = &reg;
        let pending = &a;
        scope.spawn(move || {
            rx.recv().unwrap();
            limited(other, pending);
        });
        limited(&reg, &b);
        assert_eq!(reg.get("a").unwrap().fail_count, 0);
        assert_eq!(reg.get("b").unwrap().fail_count, 1);
        tx.send(()).unwrap();
        limited(&reg, &a);
    });
    let row = reg.get("a").unwrap();
    assert_eq!(row.fail_count, 2);
    assert_eq!(row.cooldown_until, 3600200.);
    assert_eq!(row.last_status, 429);
    assert_eq!(row.state, ModelState::Cooldown);
}

#[test]
fn replaced_retired_and_manually_reset_models_ignore_late_results() {
    let reg = ModelRegistry::default();
    reg.replace_catalog("test", vec![entry("a")]);
    let old = reg.get("a").unwrap();
    reg.replace_catalog("test", vec![entry("a")]);
    limited(&reg, &old);
    limited(&reg, &old);
    assert_eq!(reg.get("a").unwrap().fail_count, 0);
    reg.replace_catalog("test", vec![]);
    limited(&reg, &old);
    assert!(reg.get("a").is_none());
    reg.replace_catalog("test", vec![entry("a")]);
    reg.record_current_probe(&old, 200, 7, true, None, 300);
    reg.learn_current_output("a", old.revision, "up", 1);
    let current = reg.get("a").unwrap();
    assert_eq!(current.state, ModelState::Unchecked);
    assert_eq!(current.output, 0);
    limited(&reg, &current);
    assert_eq!(reg.reset_cooldowns(), 1);
    limited(&reg, &current);
    let fresh = reg.get("a").unwrap();
    assert_eq!(fresh.state, ModelState::Available);
    assert_eq!(fresh.fail_count, 0);
    reg.record_current_probe(&fresh, 502, 3, false, None, 500);
    limited(&reg, &fresh);
    let last = reg.get("a").unwrap();
    assert_eq!(last.last_status, 502);
    assert_eq!(last.state, ModelState::Unchecked);
    assert_eq!(last.fail_count, 0);
}

#[test]
fn catalog_absence_does_not_replace_a_probe_failure_or_revive_it_on_return() {
    let reg = ModelRegistry::default();
    reg.upsert(entry("a"));
    let row = reg.get("a").unwrap();
    reg.record_current_probe(&row, 404, 5, false, Some("probe refused".into()), 100);
    for incoming in [vec![], vec![entry("a")]] {
        reg.publish_compatible("test", incoming, &[], true, 200)
            .unwrap();
        let latest = reg.get("a").unwrap();
        assert_eq!(latest.state, ModelState::Unavailable);
        assert_eq!(latest.error.as_deref(), Some("probe refused"));
    }
}

#[test]
fn late_probe_cannot_clear_a_new_inference_cooldown() {
    let reg = ModelRegistry::default();
    reg.upsert(entry("a"));
    let before = reg.get("a").unwrap();
    limited(&reg, &before);
    reg.record_current_probe(&before, 200, 1, true, None, 300);
    let after = reg.get("a").unwrap();
    assert_eq!(after.state, ModelState::Cooldown);
    assert_eq!(after.last_status, 429);
}
