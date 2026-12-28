use super::super::native_allowance;
use super::*;

#[tokio::test]
async fn rotation_keeps_the_dispatched_hold_and_settles_against_the_same_key_id() {
    let f = fixture().await;
    set(&f, json!({"budget":100,"tpm":100}));
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-api-key", SECRET.parse().unwrap());
    let key = f.keys.authorize(&f.state_dir, &headers, false).unwrap();
    let names = ("oa/text", "text");
    let ask = json!({"max_tokens":90,"messages":[]});
    let bound = native_allowance::bound("openai", names, 0, &ask, 10).unwrap();
    let hold = f
        .keys
        .reserve(&f.state_dir, &key, names, 10, Some(bound))
        .unwrap();
    set(&f, json!({"value":"rotated","enabled":false}));
    assert!(f.keys.renew(&f.state_dir, &key).is_err());
    assert_eq!(
        f.keys
            .replacing(|| panic!("restore during admission"))
            .status(),
        409
    );
    // settle consumes the hold. Its Drop implementation must not debit the estimate again.
    hold.settle(7);
    let next = saved(&f);
    assert_eq!(next["used"], 7);
    assert_eq!(next["value"], "rotated");
    assert_eq!(next["enabled"], false);
    assert_eq!(
        f.keys
            .replacing(|| axum::response::Response::default())
            .status(),
        200
    );
}

fn attempts(f: &Fixture, retries: u64) {
    crate::storage::update_settings(&f.state_dir, |s| {
        s["retries"]=json!(retries);
        s["chains"]=json!([{"id":"fallback","name":"fallback","enabled":true,"models":["oa/temporary","oa/bounded"]}]);
        Ok::<_,()>(())
    }).unwrap().unwrap();
}

#[tokio::test]
async fn failed_dispatch_consumes_the_estimate_before_retry_or_chain_fallback() {
    for (model, retries) in [("oa/temporary", 1), ("fallback", 0)] {
        let f = fixture().await;
        attempts(&f, retries);
        let ask = chat(model, json!({"max_tokens":40}));
        let cost = normalized_input_tokens(&ask);
        set(&f, json!({"budget":cost+40}));
        refused(&f, ask, 429, "insufficient_quota").await;
        assert_eq!(f.call_count(), 1);
        assert_eq!(f.last()["model"], "temporary");
        assert_eq!(saved(&f)["used"], cost);
    }
}

#[tokio::test]
async fn fallback_reserves_its_own_output_default_after_a_paid_refusal() {
    let f = fixture().await;
    attempts(&f, 0);
    let ask = chat("fallback", json!({}));
    let cost = normalized_input_tokens(&ask);
    set(&f, json!({"budget":cost+512}));
    let (status, body) = f.send(CHAT, ask).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(f.call_count(), 2);
    assert_eq!(f.last()["model"], "text");
    assert_eq!(saved(&f)["used"], cost + 17);
}
