use super::*;

fn metered(scenario: &str, stream: bool) -> Value {
    let mut body = chat("oa/text", json!({"stream":stream,"max_tokens":500}));
    body["messages"][0]["content"] = json!(format!("meter/{scenario}"));
    if scenario == "one-of-two" {
        body["n"] = json!(2);
    }
    body
}

#[tokio::test]
async fn usage_debits_only_answer_fields_and_accepts_explicit_terminal_zero() {
    let f = fixture().await;
    set(&f, json!({"budget":10000}));
    let mut total = 0;
    for (scenario, stream, output) in [
        ("metadata", true, 6),
        ("metadata", true, 6),
        ("collected", false, 2),
        ("zero", true, 0),
    ] {
        let body = metered(scenario, stream);
        if output != 0 {
            total += normalized_input_tokens(&body) + output;
        }
        let (status, result) = f.send(CHAT, body).await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(saved(&f)["used"], total, "{scenario}");
    }
    assert_eq!(saved(&f)["requests"], 4);
}

#[tokio::test]
async fn only_complete_final_usage_replaces_observed_estimates() {
    for scenario in ["final", "early", "partial", "incomplete", "one-of-two"] {
        let f = fixture().await;
        set(&f, json!({"budget":10000}));
        let body = metered(scenario, true);
        let expected = match scenario {
            "final" => 5,
            "incomplete" => 800,
            _ => normalized_input_tokens(&body) + 100,
        };
        let (status, result) = f.send(CHAT, body).await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(saved(&f)["used"], expected, "{scenario}");
    }
}

#[tokio::test]
async fn cancelled_answers_debit_both_limits_once_per_attempt() {
    for scenario in ["cancel", "cancel-early"] {
        let f = fixture().await;
        set(&f, json!({"budget":10000,"tpm":10000}));
        let body = metered(scenario, true);
        let cost = normalized_input_tokens(&body) + 100;
        for i in 1..=3 {
            tokio::time::timeout(Duration::from_secs(8), async {
                let mut response = f
                    .client
                    .post(format!("{}{CHAT}", f.base))
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                let mut bytes = Vec::new();
                while !String::from_utf8_lossy(&bytes).contains(&"x".repeat(400)) {
                    bytes.extend(response.chunk().await.unwrap().unwrap());
                }
                drop(response);
                while f.keys.counts() != (0, 0) || f.state.metrics.recent_logs(5).len() < i {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let logs = f.state.metrics.recent_logs(5);
            assert!(
                logs.iter()
                    .all(|row| row.status == 499 && row.output_tokens == 100)
            );
            assert_eq!(saved(&f)["used"], i as u64 * cost);
            assert_eq!(saved(&f)["requests"], i);
        }
        set(&f, json!({"tpm":cost*3}));
        refused(
            &f,
            chat("oa/text", json!({"max_tokens":1})),
            429,
            "rate_limit_error",
        )
        .await;
        set(&f, json!({"tpm":0,"budget":cost*3}));
        refused(
            &f,
            chat("oa/text", json!({"max_tokens":1})),
            429,
            "insufficient_quota",
        )
        .await;
        assert_eq!(f.call_count(), 3);
        // Give the next call exactly its reservation. Even one leaked token
        // from the three cancelled replies would prevent this dispatch.
        let next = metered("collected", false);
        let input = normalized_input_tokens(&next);
        set(&f, json!({"budget":cost*3 + input + 500}));
        let (status, reply) = f.send(CHAT, next).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(saved(&f)["used"], cost*3 + input + 2);
        assert_eq!(f.call_count(), 4);
        assert_eq!(f.keys.counts(), (0, 0));
    }
}

#[tokio::test]
async fn next_waiter_sees_previous_charge_before_dispatch() {
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, proceed) = tokio::sync::oneshot::channel();
    let f = super::super::native_protocol_tests::fixture_with_pause(Some((started, proceed))).await;
    let ask = chat("oa/text", json!({"max_tokens":40}));
    set(
        &f,
        json!({"limit":1,"budget":normalized_input_tokens(&ask)+40}),
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        let next = async {
            ready.await.unwrap();
            refused(&f, ask.clone(), 429, "insufficient_quota").await;
        };
        let resume = async {
            while f.keys.counts() != (1, 1) {
                tokio::task::yield_now().await;
            }
            release.send(()).unwrap();
        };
        tokio::join!(f.json(CHAT, ask.clone()), next, resume);
    })
    .await
    .unwrap();
    assert_eq!(saved(&f)["requests"], 2);
    assert_eq!(saved(&f)["used"], 17);
    assert_eq!(f.call_count(), 1);
}

#[tokio::test]
async fn limited_keys_refuse_unbounded_sessions_and_reserve_default_output() {
    for (kind, status, message) in [
        ("opencode", 400, "bridge retries"),
        ("free", 400, "bridge retries"),
        ("zai", 429, "remaining token budget"),
    ] {
        let f = fixture().await;
        let ask = chat("oa/text", json!({}));
        crate::storage::update_settings(&f.state_dir, |s| {
            s["providers"][0]["kind"] = json!(kind);
            s["keys"][0]["budget"] = json!(normalized_input_tokens(&ask) + 127_999);
            Ok::<_, ()>(())
        })
        .unwrap()
        .unwrap();
        let (got, text) = f.send(CHAT, ask).await;
        assert_eq!(got, status, "{kind}: {text}");
        assert!(text.contains(message), "{kind}: {text}");
        assert_eq!(saved(&f)["used"].as_u64().unwrap_or_default(), 0);
        assert_eq!(f.keys.counts(), (0, 0));
        assert_eq!(f.call_count(), 0);
    }
}

#[tokio::test]
async fn cancelling_queued_inference_does_not_consume_the_active_hold() {
    use crate::gateway::native_inference as inference;
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, proceed) = tokio::sync::oneshot::channel();
    let f = super::super::native_protocol_tests::fixture_with_pause(Some((started, proceed))).await;
    let ask = chat("oa/text", json!({"max_tokens":40}));
    set(&f, json!({"budget":1000,"limit":1}));
    let cancel = async {
        ready.await.unwrap();
        let key = ClientKey::read(&saved(&f));
        let headers = axum::http::HeaderMap::new();
        let pending = inference::handle(
            &f.state, inference::Protocol::route(CHAT).unwrap(), key, &headers,
            axum::body::Body::from(ask.to_string()),
        );
        tokio::select! {
            result = pending => panic!("unexpected status {}", result.status()),
            _ = async {
                while f.keys.counts() != (1, 1) {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        assert_eq!(f.keys.counts(), (1, 0));
        assert_eq!(saved(&f)["used"].as_u64().unwrap_or_default(), 0);
        release.send(()).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(f.json(CHAT, ask.clone()), cancel);
    }).await.unwrap();
    assert_eq!(f.keys.counts(), (0, 0));
    assert_eq!(saved(&f)["used"], 17);
    assert_eq!(f.call_count(), 1);
    assert_eq!(f.keys.replacing(axum::response::Response::default).status(), 200);
}
