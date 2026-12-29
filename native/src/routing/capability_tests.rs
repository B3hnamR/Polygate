use super::capabilities::{Capabilities, Signals};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    kind: String,
    features: Signals,
    expected: Capabilities,
}

#[test]
fn catalog_parity() {
    let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/catalog.json"));
    let cases: Vec<Case> = serde_json::from_slice(bytes).unwrap();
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

#[test]
fn incomplete_catalog_retains_previous_rows_and_invalid_inputs_cannot_publish() {
    use super::reconcile::Refresh;
    use serde_json::json;
    let input=json!({"id":8,"kind":"openai","selected":false,"now":1000,"authoritative":false,
        "rows":[{"seen":false,"absent":false,"available":true,"checked":0,"model":"private"}],
        "features":[{"code":false,"thinker":false,"light":false,"large":false,
        "context":0,"knownContext":0,"priorContext":0,"output":1024,"knownOutput":0,
        "priorOutput":0,"learned":0,"reasoning":false,"knownReasoning":false,
        "priorReasoning":false,"tools":true}]});
    for field in ["rows","features","authoritative"] {
        let mut bad=input.clone();
        bad[field]=json!("private");
        assert!(serde_json::from_value::<Refresh>(bad).is_err());
    }
    let valid: Refresh=serde_json::from_value(input).unwrap();
    assert_eq!(serde_json::to_value(valid.plan()).unwrap(),json!({
        "actions":["keep"],"capabilities":[{"score":50,"priority":100,"context":0,
        "output":1024,"reasoning":false,"tools":true}]}));
}
