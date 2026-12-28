use super::*;

#[tokio::test]
async fn retries_and_crlf_complete_once_while_short_nonstream_replies_fail() {
    for (model, stream, expected) in [
        ("recover", false, 200),
        ("crlf", true, 200),
        ("cut", false, 502),
    ] {
        let f = fixture().await;
        crate::storage::update_settings(&f.state_dir, |s| {
            s["cooldowns"] = json!(true);
            s["retries"] = json!(1);
            s["providers"][0]["apiKey"] = json!("remote-secret-key");
            Ok::<_, ()>(())
        })
        .unwrap()
        .unwrap();
        let id = format!("oa/{model}");
        let chat = json!({"model":id,"stream":stream,"messages":[{"role":"user","content":"private-prompt-4417"}]});
        let (status, reply) = f.send("/v1/chat/completions", chat).await;
        assert_eq!(status, expected, "{model}: {reply}");
        if model == "cut" {
            assert!(reply.contains("ended before a terminal event"), "{reply}");
            assert!(!reply.contains("partial"));
        }
        if stream {
            assert!(reply.contains("[DONE]"), "{reply}");
        }
        let logs = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let rows = f.metrics.recent_logs(5);
                if !rows.is_empty() {
                    break rows;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(logs.len(), 1);
        let row = &logs[0];
        assert_eq!(row.status, expected);
        if expected == 200 {
            let model = f.models.get(&id).unwrap();
            assert_eq!(model.state, ModelState::Available);
            assert_eq!(model.fail_count, 0);
            assert_eq!(model.cooldown_until, 0.0);
            assert!(row.error.is_empty());
        }
        let attempts = row.detail.as_ref().unwrap()["attempts"].as_array().unwrap();
        if model == "recover" {
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[0]["response"]["status"], 503);
            assert_eq!(attempts[1]["response"]["status"], 200);
        }
        let text = serde_json::to_string(row).unwrap();
        for secret in [
            "private-prompt-4417",
            "remote-secret-key",
            SECRET,
            "upstream-secret",
        ] {
            assert!(
                !text.contains(secret),
                "private data escaped into request log"
            );
        }
    }
}

#[test]
fn redact_bearer_tokens_in_activity_errors() {
    let text = super::super::native_diagnostics::redact("Bad request: Bearer upstream-secret");
    assert_eq!(text, "Bad request: [redacted]");
}
