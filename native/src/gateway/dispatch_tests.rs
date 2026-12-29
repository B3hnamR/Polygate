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
fn dispatch_parity() {
    let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/dispatch.json"));
    let cases: Cases = serde_json::from_slice(bytes).unwrap();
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

#[test]
fn dispatch_smoke_tracks_fractional_delays_and_independent_failure_decisions() {
    use serde_json::json;
    let mut health: super::health::Health = serde_json::from_value(json!({
        "state":"available","failCount":0,"cooldownUntil":0
    })).unwrap();
    for (status, quota, count, until) in [
        (429, false, 1, 1_000_099.5),
        (403, true, 2, 3_600_100.0),
        (200, false, 0, 0.0),
    ] {
        let event = json!({"status":status,"quota":quota,"cooldowns":true,
            "firstPause":900000,"retryAfter":999999.5,"now":100});
        health = health.next(serde_json::from_value(event).unwrap());
        let state = if count == 0 { "available" } else { "cooldown" };
        assert_eq!(serde_json::to_value(&health).unwrap(),
            json!({"state":state,"failCount":count,"cooldownUntil":until}));
    }
    for (kind, status, remaining, chain, later, expected) in [
        ("http", 503, true, false, false, "retry"),
        ("http", 503, false, false, false, "finish"),
        ("http", 403, true, false, false, "reject"),
        ("http", 403, true, true, true, "finish"),
        ("route", 0, true, false, true, "next"),
        ("transport", 0, false, false, false, "finish"),
        ("http", 400, true, false, false, "finish"),
    ] {
        let frame: Failure = serde_json::from_value(json!({"id":1,"kind":kind,
            "status":status,"remaining":remaining,"chain":chain,"later":later,
            "refused":false,"pool":false})).unwrap();
        assert_eq!(frame.decide(), expected);
    }
}
