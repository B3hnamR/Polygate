use super::capabilities::{Capabilities, Signals};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    kind: String,
    features: Signals,
    expected: Capabilities,
}

#[test]
#[ignore = "compares native metadata with the standalone worker"]
fn catalog_parity() {
    let temp = tempfile::tempdir().unwrap();
    let result = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/catalog-reference.test.ts"])
        .env("PG_PARITY_DIR", temp.path())
        .status()
        .unwrap();
    assert!(result.success());
    let bytes = std::fs::read(temp.path().join("catalog.json")).unwrap();
    let cases: Vec<Case> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(cases.len(), 864);
    for (i, case) in cases.into_iter().enumerate() {
        assert_eq!(
            case.features.resolve(&case.kind),
            case.expected,
            "case {i} ({})",
            case.kind
        );
    }
}

#[test]
fn refresh_combines_rank_and_omissions_without_revealing_identifiers() {
    let input = serde_json::json!({
        "id":4,"now":1000,"kind":"workbuddy","selected":false,"authoritative":true,
        "rows":[{"seen":false,"absent":false,"available":true,"checked":0}],
        "features":[{"code":true,"thinker":true,"light":false,"large":true,
          "context":0,"knownContext":0,"priorContext":4096,
          "output":8192,"knownOutput":0,"priorOutput":0,"learned":2048,
          "reasoning":false,"knownReasoning":false,"priorReasoning":true,"tools":true}]
    });
    let refresh: super::reconcile::Refresh = serde_json::from_value(input).unwrap();
    assert_eq!(
        serde_json::to_value(refresh.plan()).unwrap(),
        serde_json::json!({
            "actions":["remove"],
            "capabilities":[{"score":83,"priority":100,"context":4096,
               "output":2048,"reasoning":false,"tools":true}]
        })
    );
}
