use super::*;

async fn setup(kind: &str, budget: u64) -> Fixture {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        let provider = &mut s["providers"][0];
        assert!(provider["baseUrl"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:"));
        provider["kind"] = json!(kind);
        s["keys"][0]["budget"] = json!(budget);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    f
}
fn ask(mixed: bool) -> Value {
    chat(
        "oa/reduce",
        if mixed {
            json!({"max_tokens":1000,"max_completion_tokens":9000})
        } else {
            json!({"max_tokens":9000})
        },
    )
}

#[tokio::test]
async fn reduced_output_requires_new_allowance_and_charges_both_dispatches() {
    for (kind, mixed) in [("openai", false), ("kilo", false), ("openai", true)] {
        let body = ask(mixed);
        let f = setup(kind, normalized_input_tokens(&body) + 9000).await;
        let (status, result) = f.send(CHAT, body.clone()).await;
        assert_eq!(status, 200, "{kind} {result}");
        assert_eq!(saved(&f)["used"], 62 + 17);
        let key = if mixed {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        let expected = if kind == "kilo" { 4096 } else { 8192 };
        let sent = f.requests();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0][key], 9000);
        assert_eq!(sent[1][key], expected);
        if mixed {
            assert_eq!(sent[1]["max_tokens"], 1000);
        }
        if kind == "openai" {
            set(&f, json!({"budget":20000}));
            f.json(CHAT, body).await;
            assert_eq!(f.call_count(), 3);
            assert_eq!(f.last()[key], 8192);
        }
    }
}

#[tokio::test]
async fn refusal_usage_blocks_the_reduced_retry_before_dispatch() {
    for (kind, mixed) in [("openai", false), ("kilo", false), ("openai", true)] {
        let body = ask(mixed);
        let f = setup(kind, normalized_input_tokens(&body) + 9000).await;
        // Hold the rest of the retry capacity by returning the whole budget in the refusal.
        let mut ask = body.clone();
        ask["messages"][0]["content"] = json!("exhaust");
        let budget = 9500;
        set(&f, json!({"budget":budget}));
        refused(&f, ask, 429, "insufficient_quota").await;
        assert_eq!(f.call_count(), 1);
        assert_eq!(saved(&f)["used"], budget);
    }
}

#[tokio::test]
async fn unrestricted_retry_is_bounded_and_unrelated_400_is_terminal() {
    for (model, status, calls) in [("reduce", 200, 2), ("repeat", 400, 2), ("denied", 400, 1)] {
        let f = setup("openai", 0).await;
        let (code, reply) = f
            .send(
                CHAT,
                chat(&format!("oa/{model}"), json!({"max_tokens":9000})),
            )
            .await;
        assert_eq!(code, status, "{reply}");
        assert_eq!(f.call_count(), calls, "{model}");
        if model == "reduce" {
            assert_eq!(saved(&f)["used"], 17);
        }
        if model == "repeat" {
            assert!(reply.contains("maximum is 8192"), "{reply}");
            let ask = chat("oa/repeat", json!({"max_tokens":9000}));
            assert_eq!(f.send(CHAT, ask).await.0, 400);
            let tokens: Vec<_> = f
                .requests()
                .iter()
                .map(|b| b["max_tokens"].as_u64().unwrap())
                .collect();
            assert_eq!(tokens, [9000, 8192, 9000, 8192]);
        }
    }
}
