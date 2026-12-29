use super::*;
use crate::gateway::kilo_service::parse_free_catalog;
const CHAT: &str = "/v1/chat/completions";

fn request(model: &str, text: &str, max: u64) -> Value {
    json!({"model":format!("oa/{model}"),"messages":[{"role":"user","content":text}],"max_tokens":max})
}
async fn kilo() -> Fixture {
    let f = fixture().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["providers"][0]["kind"] = json!("kilo");
        s["cooldowns"] = json!(true);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    f
}

#[test]
fn kilo_free_catalog_filters_safety_paid_audio_and_keeps_chat_metadata() {
    let rows=parse_free_catalog(&json!({"data":[
        {"id":"kilo-auto/free","name":"Auto Free","isFree":true,"context_length":256000,"top_provider":{"max_completion_tokens":65536},"supported_parameters":["tools","reasoning"]},
        {"id":"vendor/busy:free","isFree":true},
        {"id":"vendor/gone:free","isFree":true},
        {"id":"vendor/big:free","isFree":true},
        {"id":"nvidia/nemotron-content-safety:free","isFree":true},
        {"id":"vendor/paid-model","isFree":false},
        {"id":"google/lyria-audio","isFree":false,"pricing":{"prompt":"0","completion":"0"}}
    ]})).unwrap();
    assert_eq!(
        rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        [
            "kilo-auto/free",
            "vendor/busy:free",
            "vendor/gone:free",
            "vendor/big:free"
        ]
    );
    assert_eq!(
        (rows[0].context_length, rows[0].max_output),
        (256000, 65536)
    );
    assert!(rows[0].reasoning && rows[0].tool_call);
}

#[tokio::test]
async fn dashboard_rejects_deleting_builtins_and_retains_saved_providers() {
    let f = fixture().await;
    let ids = [
        "kilo",
        "opencode",
        "deepai",
        "nexamodel",
        "qwenwork",
        "freebuff",
        "workbuddy",
    ];
    crate::storage::update_settings(&f.state_dir, |s| {
        let providers = s["providers"].as_array_mut().unwrap();
        for id in ids {
            if !providers.iter().any(|entry| entry["id"] == id) {
                let kind = if id == "nexamodel" { "openai" } else { id };
                providers.push(json!({"id":id,"kind":kind,"name":id,"enabled":false}));
            }
        }
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let before = crate::storage::load_settings(&f.state_dir).unwrap();
    for id in ids {
        let r = f
            .client
            .post(format!("{}/admin/providers/delete", f.base))
            .bearer_auth("synthetic")
            .json(&json!({"id":id}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{id}");
        assert!(r.text().await.unwrap().contains("built-in"));
    }
    assert_eq!(crate::storage::load_settings(&f.state_dir).unwrap(), before);
}

#[tokio::test]
async fn kilo_uses_only_saved_auth_and_retries_large_output_once() {
    let f = kilo().await;
    let reply = f.json(CHAT, request("text", "kilo-anonymous", 100)).await;
    assert_eq!(reply["choices"][0]["message"]["content"], "hello");
    crate::storage::update_settings(&f.state_dir, |s| {
        s["providers"][0]["apiKey"] = json!("saved-fixture");
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    f.json(CHAT, request("text", "kilo-saved", 100)).await;
    f.json(CHAT, request("text", "limit/unnamed", 32000)).await;
    f.json(CHAT, request("text", "limit/unnamed", 100)).await;
    assert_eq!(
        f.requests()
            .iter()
            .map(|b| b["max_tokens"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [100, 100, 32000, 4096, 100]
    );
}

#[tokio::test]
async fn kilo_paid_auth_retires_only_the_missing_model() {
    let f = kilo().await;
    let (status, reply) = f.send(CHAT, request("text", "kilo-gone", 100)).await;
    assert_eq!(status, 404, "{reply}");
    assert_eq!(
        f.models.get("oa/text").unwrap().state,
        ModelState::Unavailable
    );
    f.json(CHAT, request("reduce", "ok", 100)).await;
}

#[tokio::test]
async fn kilo_busy_model_rests_two_minutes_without_pausing_others() {
    let f = kilo().await;
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as f64
    };
    let before = now();
    let (status, reply) = f.send(CHAT, request("text", "kilo-busy", 100)).await;
    assert_eq!(status, 429, "{reply}");
    let m = f.models.get("oa/text").unwrap();
    assert_eq!(m.state, ModelState::Cooldown);
    assert!(
        (before + 120000.0..=now() + 120000.0).contains(&m.cooldown_until),
        "delay {}",
        m.cooldown_until - before
    );
    f.json(CHAT, request("reduce", "ok", 100)).await;
}
