use super::catalog_cache::{Command::*, run};
use serde_json::json;

#[test]
fn live_catalog_filters_future_rows_and_prefers_exact_over_alias() {
    let slot = "test-live-catalog".to_owned();
    let apply = |command| run(slot.clone(), command).unwrap();
    let body = json!({"protocol":1,"issuedAt":1,"refreshAt":100,"version":"test","fetchId":"f",
    "recommendedKey":"next","rows":[
        null,{"key":"first","handle":"one","displayName":"First","replacesKeys":["next"]},
        {"key":"next","handle":"two","displayName":"Next","opensAt":50}
    ]})
    .to_string();
    assert_eq!(apply(Publish { body, now: 10 }), true);
    assert_eq!(apply(Read)["rows"][0]["sortOrder"], 0);
    for (now, wire) in [(49, "one"), (50, "two")] {
        let selected = apply(Select {
            requested: " next ".into(),
            now,
        });
        assert_eq!(selected["wireModel"], wire);
        assert_eq!(selected["fetchId"], "f");
    }
    assert_eq!(apply(Status { now: 99 }), "fresh");
    assert_eq!(apply(Status { now: 100 }), "due");
    assert_eq!(apply(Remove), true);
    assert!(apply(Read).is_null());
}

#[test]
fn clearing_models_preserves_the_stale_limit_until_account_removal() {
    let apply = |command| run("test-refresh-cooldown".to_owned(), command).unwrap();
    assert_eq!(apply(Reserve { now: 0 }), true);
    assert_eq!(apply(Clear), true);
    assert_eq!(apply(Reserve { now: 4999 }), false);
    assert_eq!(apply(Reserve { now: 5000 }), true);
    assert_eq!(apply(Remove), true);
    assert_eq!(apply(Reserve { now: 5001 }), true);
    assert_eq!(apply(Remove), true);
}

#[test]
fn insufficient_output_space_never_spends_a_reservation() {
    let input =
        br#"{"op":"catalog","slot":"test-capacity","command":{"action":"reserve","now":0}}"#;
    let mut out = [0u8; 5];
    for (capacity, expected) in [(4, -5), (5, 4), (5, 5)] {
        // SAFETY: disjoint live buffers with the declared capacity.
        let result = unsafe {
            super::pg_freebuff_policy_v1(
                input.as_ptr(),
                input.len() as u64,
                out.as_mut_ptr(),
                capacity,
            )
        };
        assert_eq!(result, expected);
    }
    assert_eq!(run("test-capacity".into(), Remove), Some(json!(true)));
}
