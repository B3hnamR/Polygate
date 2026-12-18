use super::{Access, Key, Ledger, Request};

fn request(now: u64, count: bool) -> Request {
    let tag = "a".repeat(64);
    Request {
        id: 1,
        now,
        count,
        presented: tag.clone(),
        keys: vec![Key {
            id: "local".into(),
            tag,
            enabled: true,
            expires: 0,
            used: 0,
            budget: 0,
            tpm: 0,
            rpm: 1,
        }],
    }
}

#[test]
fn rejects_missing_wrong_and_revoked_credentials() {
    let mut access = Access::default();
    let mut ledger = Ledger::default();
    for tag in [String::new(), "b".repeat(64)] {
        let mut req = request(5, true);
        req.presented = tag;
        assert_eq!(access.decide(req, &mut ledger), "invalid");
    }
    let mut req = request(5, true);
    req.keys[0].enabled = false;
    assert_eq!(access.decide(req, &mut ledger), "0:disabled");
    let mut req = request(5, true);
    req.keys[0].expires = 4;
    assert_eq!(access.decide(req, &mut ledger), "0:expired");
    let mut req = request(5, true);
    req.keys[0].budget = 10;
    req.keys[0].used = 10;
    assert_eq!(access.decide(req, &mut ledger), "0:budget");
    let mut req = request(5, true);
    req.keys[0].expires = 5;
    assert_eq!(access.decide(req, &mut ledger), "0:ok");
}

#[test]
fn only_counted_calls_consume_a_minute_slot() {
    let mut access = Access::default();
    let mut ledger = Ledger::default();
    for (now, count, reply) in [
        (0, false, "0:ok"),
        (0, true, "0:ok"),
        (1, true, "0:rpm:60"),
        (59999, false, "0:ok"),
        (59999, true, "0:rpm:1"),
        (60000, true, "0:ok"),
    ] {
        assert_eq!(access.decide(request(now, count), &mut ledger), reply);
    }
}

#[test]
fn token_denial_preserves_the_request_slot() {
    let mut access = Access::default();
    let mut ledger = Ledger::default();
    let frame = serde_json::from_str(
        r#"{"op":"reserve","key":"local","id":9,"amount":10,"budget":0,
        "bound":{"kind":"openai","input":0,"ceiling":10,"fixed":false,"n":1,"best":1},
        "used":0,"now":0,"tpm":10,"permission":{"model":"one/a","grants":[],"kinds":{}}}"#,
    )
    .unwrap();
    assert_eq!(ledger.apply(frame).unwrap().1, "ok");
    let mut req = request(1, true);
    req.keys[0].tpm = 10;
    assert_eq!(access.decide(req, &mut ledger), "0:rate:1");
    assert_eq!(access.decide(request(2, true), &mut ledger), "0:ok");
}
