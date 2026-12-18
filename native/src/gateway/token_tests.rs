use super::{Frame::*, Ledger, MINUTE};

fn reserve(id: u64, amount: u64, now: u64) -> super::Frame {
    Reserve {
        id,
        key: "a".into(),
        permission: super::super::grants::Permission {
            model: "test/a".into(),
            upstream: None,
            grants: vec![],
            kinds: Default::default(),
        },
        amount,
        used: 10,
        budget: 110,
        tpm: 100,
        now,
    }
}

#[test]
fn holds_survive_minute_and_settle_once() {
    let mut ledger = Ledger::default();
    assert_eq!(ledger.apply(reserve(1, 100, 0)).unwrap().1, "ok");
    assert_eq!(ledger.apply(reserve(2, 1, MINUTE)).unwrap().1, "budget");
    for _ in 0..2 {
        ledger.apply(Settle {
            evidence: None,
            id: 1,
            tokens: Some(20),
            now: MINUTE,
        });
    }
    assert_eq!(
        ledger.apply(reserve(3, 81, MINUTE + 1)).unwrap().1,
        "allowance:60"
    );
    assert_eq!(ledger.apply(reserve(4, 80, MINUTE + 1)).unwrap().1, "ok");
    assert_eq!(
        ledger
            .apply(Check {
                id: 5,
                key: "a".into(),
                now: MINUTE * 2 - 1,
                tpm: 100
            })
            .unwrap()
            .1,
        "rate:1"
    );
    assert_eq!(ledger.apply(reserve(6, 20, MINUTE * 2)).unwrap().1, "ok");
}

#[test]
fn malformed_usage_charges_hold_and_other_keys_stay_independent() {
    let mut ledger = Ledger::default();
    ledger.apply(reserve(1, 100, 0));
    ledger.apply(Settle {
        evidence: None,
        id: 1,
        tokens: None,
        now: 1,
    });
    assert_eq!(ledger.apply(reserve(2, 1, 2)).unwrap().1, "rate:60");
    assert_eq!(
        ledger
            .apply(Check {
                id: 3,
                key: "b".into(),
                now: 2,
                tpm: 1
            })
            .unwrap()
            .1,
        "ok"
    );
    assert_eq!(ledger.apply(reserve(4, 100, MINUTE + 1)).unwrap().1, "ok");
}

#[test]
fn zero_hold_can_still_record_actual_usage_after_cleanup() {
    let mut ledger = Ledger::default();
    ledger.apply(reserve(1, 0, 0));
    ledger.apply(Settle {
        evidence: None,
        id: 1,
        tokens: Some(95),
        now: MINUTE,
    });
    assert_eq!(
        ledger.apply(reserve(2, 6, MINUTE)).unwrap().1,
        "allowance:60"
    );
}

#[test]
fn metered_hold_is_debited_once_even_if_the_worker_repeats_a_frame() {
    let mut ledger = Ledger::default();
    ledger.apply(reserve(1, 100, 0));
    let frame = serde_json::json!({"op":"settle","id":1,"now":1,"evidence":{
        "estimated":70,"reported":{"input":0,"output":0},"characters":120
    }});
    for _ in 0..2 {
        ledger.apply(serde_json::from_value(frame.clone()).unwrap());
    }
    assert_eq!(ledger.apply(reserve(2, 1, 2)).unwrap().1, "rate:60");
    assert_eq!(ledger.accounts["a"].recent, 100);
    assert_eq!(ledger.accounts["a"].held, 0);
}
