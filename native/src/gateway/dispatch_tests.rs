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
struct Cases {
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
