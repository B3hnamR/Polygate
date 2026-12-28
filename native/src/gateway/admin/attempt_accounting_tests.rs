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
            .replacing(axum::response::Response::default)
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

#[tokio::test]
async fn unsafe_provider_usage_cannot_consume_the_whole_key() {
    let f = fixture().await;
    set(&f, json!({"budget":1000}));
    let ask = chat("oa/unsafe", json!({"max_tokens":40}));
    let cost = normalized_input_tokens(&ask);
    let (status, reply) = f.send(CHAT, ask).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(saved(&f)["used"], cost + 1);
    f.json(CHAT, chat("oa/text", json!({"max_tokens":40})))
        .await;
    assert_eq!(saved(&f)["used"], cost + 18);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-api-key", SECRET.parse().unwrap());
    let key = f.keys.authorize(&f.state_dir, &headers, false).unwrap();
    let names = ("oa/text", "text");
    let ask = json!({"max_tokens":9,"messages":[]});
    let bound = native_allowance::bound("openai", names, 0, &ask, 1).unwrap();
    f.keys
        .reserve(&f.state_dir, &key, names, 1, Some(bound))
        .unwrap()
        .settle(u64::MAX);
    assert_eq!(saved(&f)["used"], cost + 28);
}

#[tokio::test]
async fn overrun_charges_observed_content_without_forwarding_the_excess() {
    let f = fixture().await;
    let ask = chat("oa/large", json!({"max_tokens":40,"stream":true}));
    let cost = normalized_input_tokens(&ask);
    set(&f, json!({"budget":cost+40}));
    let (_, reply) = f.send(CHAT, ask).await;
    assert!(!reply.contains(&"x".repeat(400)));
    assert!(
        reply.contains("insufficient_quota") && reply.contains("reserved token allowance"),
        "{reply}"
    );
    assert_eq!(saved(&f)["used"], cost + 100);
    assert_eq!(
        f.keys
            .replacing(axum::response::Response::default)
            .status(),
        200
    );
}

#[tokio::test]
async fn cancelled_stream_debits_partial_text_and_frees_the_unused_hold() {
    let f = fixture().await;
    let ask = chat("oa/pending", json!({"max_tokens":40,"stream":true}));
    let cost = normalized_input_tokens(&ask);
    set(&f, json!({"budget":2*(cost+40)}));
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut response = f
            .client
            .post(format!("{}{CHAT}", f.base))
            .json(&ask)
            .send()
            .await
            .unwrap();
        let mut received = Vec::new();
        while let Some(bytes) = response.chunk().await.unwrap() {
            received.extend(bytes);
            if String::from_utf8_lossy(&received).contains("partial") {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&received).contains("partial"));
        drop(response);
        while f.keys.counts() != (0, 0) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(saved(&f)["used"], cost + 2);
    f.json(CHAT, chat("oa/text", json!({"max_tokens":40})))
        .await;
    assert_eq!(saved(&f)["used"], cost + 19);
}

#[tokio::test]
async fn multiple_choices_keep_the_full_hold_until_the_last_choice_finishes() {
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, proceed) = tokio::sync::oneshot::channel();
    let f = super::super::native_protocol_tests::fixture_with_pause(Some((started, proceed))).await;
    let ask = chat("oa/pair", json!({"max_tokens":40,"n":2}));
    set(&f, json!({"budget":normalized_input_tokens(&ask)+80}));
    let race = async {
        let compete = async {
            ready.await.unwrap();
            refused(&f, ask.clone(), 429, "insufficient_quota").await;
            assert_eq!(saved(&f)["used"].as_u64().unwrap_or_default(), 0);
            release.send(()).unwrap();
        };
        let (answer, _) = tokio::join!(f.json(CHAT, ask.clone()), compete);
        assert_eq!(answer["choices"].as_array().unwrap().len(), 2);
    };
    tokio::time::timeout(Duration::from_secs(8), race)
        .await
        .unwrap();
    assert_eq!(saved(&f)["used"], 6);
    assert_eq!(f.call_count(), 1);
}

#[tokio::test]
async fn active_edits_release_holds_and_charge_only_surviving_keys() {
    for edit in ["disable", "regenerate", "reset", "delete"] {
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, proceed) = tokio::sync::oneshot::channel();
        let f =
            super::super::native_protocol_tests::fixture_with_pause(Some((started, proceed))).await;
        let ask = chat("oa/text", json!({"max_tokens":40}));
        let limit = normalized_input_tokens(&ask) + 40;
        set(&f, json!({"budget":limit}));
        let original = saved(&f);
        let race = async {
            let change = async {
                ready.await.unwrap();
                match edit {
                    "disable" => set(&f, json!({"enabled":false})),
                    "regenerate" => set(&f, json!({"value":"replacement"})),
                    "reset" => f.keys.reset(&f.state_dir, "k"),
                    "delete" => {
                        crate::storage::update_settings(&f.state_dir, |s| {
                            s["keys"] = json!([]);
                            Ok::<_, ()>(())
                        })
                        .unwrap()
                        .unwrap();
                        f.keys.forget("k");
                    }
                    _ => unreachable!(),
                }
                release.send(()).unwrap();
            };
            tokio::join!(f.json(CHAT, ask.clone()), change);
        };
        tokio::time::timeout(Duration::from_secs(8), race)
            .await
            .unwrap();
        if edit == "delete" {
            assert!(saved(&f).is_null());
            crate::storage::update_settings(&f.state_dir, |s| {
                s["keys"] = json!([original]);
                Ok::<_, ()>(())
            })
            .unwrap()
            .unwrap();
            f.json(CHAT, ask).await;
        }
        assert_eq!(saved(&f)["used"], 17, "{edit}");
        assert_eq!(
            f.keys
                .replacing(axum::response::Response::default)
                .status(),
            200
        );
    }
}

#[tokio::test]
async fn broken_connection_charges_one_estimate_and_releases_capacity() {
    let f = fixture().await;
    let ask = chat("oa/text", json!({"max_tokens":40}));
    let cost = normalized_input_tokens(&ask);
    let list = || f.client.get(format!("{}/v1/models", f.base)).send();
    assert_eq!(list().await.unwrap().status(), 200);
    assert_eq!(saved(&f)["requests"].as_u64().unwrap_or_default(), 0);
    // The local socket closes without returning HTTP headers.
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", socket.local_addr().unwrap());
    crate::storage::update_settings(&f.state_dir, |s| {
        s["providers"][0]["baseUrl"] = json!(base);
        s["retries"] = json!(0);
        s["keys"][0]["budget"] = json!(cost + 40);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let close = async {
        let (peer, _) = socket.accept().await.unwrap();
        peer.readable().await.unwrap();
        drop(peer);
    };
    let ((status, reply), _) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(f.send(CHAT, ask), close)
    })
    .await
    .unwrap();
    assert_eq!(status, 502, "{reply}");
    assert_eq!(list().await.unwrap().status(), 200);
    let key = saved(&f);
    assert_eq!(key["requests"], 1);
    assert!(key["lastUsed"].as_u64().unwrap() > 0);
    assert_eq!(saved(&f)["used"], cost);
    assert_eq!(
        f.keys
            .replacing(axum::response::Response::default)
            .status(),
        200
    );
}

#[tokio::test]
async fn invalid_local_endpoint_releases_the_hold_without_billing_input() {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["providers"][0]["baseUrl"] = json!("http://[");
        s["retries"] = json!(0);
        s["keys"][0]["budget"] = json!(1000);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let (status, reply) = f
        .send(CHAT, chat("oa/text", json!({"max_tokens":40})))
        .await;
    assert_eq!(status, 502, "{reply}");
    assert_eq!(f.call_count(), 0);
    assert_eq!(saved(&f)["used"].as_u64().unwrap_or_default(), 0);
    assert_eq!(
        f.keys
            .replacing(axum::response::Response::default)
            .status(),
        200
    );
}
