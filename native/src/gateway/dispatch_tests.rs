use super::{attempt::Failure, metering::Evidence};
use serde::Deserialize;

#[derive(Deserialize)]
struct Decision {
    frame: Failure,
    action: String,
}

#[derive(Deserialize)]
struct Charge {
    sample: Evidence,
    tokens: u64,
}

#[derive(Deserialize)]
struct Limit {
    bound: super::bounds::Bound,
    expected: u64,
}

#[derive(Deserialize)]
struct Transition {
    current: super::health::Health,
    event: super::health::Observation,
    expected: super::health::Health,
}

#[derive(Deserialize)]
struct Cases {
    health: Vec<Transition>,
    bounds: Vec<Limit>,
    decisions: Vec<Decision>,
    charges: Vec<Charge>,
}

#[test]
#[ignore = "requires the compatibility Bun runtime"]
fn dispatch_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/dispatch-reference.test.ts"])
        .env("PG_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(dir.path().join("dispatch.json")).unwrap();
    let cases: Cases = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(cases.decisions.len(), 352);
    assert_eq!(cases.charges.len(), 144);
    assert_eq!(cases.bounds.len(), 96);
    assert_eq!(cases.health.len(), 512);
    for (i, case) in cases.health.into_iter().enumerate() {
        assert_eq!(case.current.next(case.event), case.expected, "health {i}");
    }
    for (i, case) in cases.bounds.into_iter().enumerate() {
        assert_eq!(case.bound.amount(), Some(case.expected), "allowance {i}");
    }
    for case in cases.decisions {
        assert_eq!(
            case.frame.decide(),
            case.action,
            "attempt {}",
            case.frame.id
        );
    }
    for (i, case) in cases.charges.into_iter().enumerate() {
        assert_eq!(case.sample.charge(), case.tokens, "debit {i}");
    }
}
