//! Client key rules through the real router, with synthetic keys and models.
use super::native_keys::{ClientKey, KeyGate};
use super::native_protocol_tests::{Fixture, SECRET, fixture};
use serde_json::{Value, json};
use std::time::Duration;

fn set(f: &Fixture, patch: Value) {
    let edit = |settings: &mut Value| {
        for (field, value) in patch.as_object().unwrap() {
            settings["keys"][0][field] = value.clone();
        }
        Ok::<_, ()>(())
    };
    crate::storage::update_settings(&f.state_dir, edit)
        .unwrap()
        .unwrap();
}

fn saved(f: &Fixture) -> Value {
    f.keys.save(&f.state_dir);
    crate::storage::load_settings(&f.state_dir).unwrap()["keys"][0].clone()
}

fn chat(model: &str, extra: Value) -> Value {
    let mut body = json!({ "model": model, "messages": [{ "role": "user", "content": "hi" }] });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    body
}

const CHAT: &str = "/v1/chat/completions";

async fn refused(f: &Fixture, body: Value, status: u16, kind: &str) {
    let (got, text) = f.send(CHAT, body).await;
    let error: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (got, error["error"]["type"].as_str().unwrap()),
        (status, kind),
        "{text}"
    );
}

#[tokio::test]
async fn a_valid_key_is_always_required() {
    let f = fixture().await;
    for path in ["/v1/models", "/v1/anything"] {
        let anonymous = reqwest::get(format!("{}{path}", f.base)).await.unwrap();
        assert_eq!(anonymous.status(), 401);
    }
    let mcp = reqwest::Client::new()
        .post(format!("{}/mcp", f.base))
        .body("{}");
    assert_eq!(mcp.send().await.unwrap().status(), 401);
    let header = f
        .client
        .get(format!("{}/v1/models", f.base))
        .header("authorization", "Basic x")
        .header("x-api-key", SECRET);
    assert_eq!(header.send().await.unwrap().status(), 200);

    let text = || chat("oa/text", json!({}));
    set(&f, json!({ "enabled": false }));
    refused(&f, text(), 403, "permission_error").await;
    set(&f, json!({ "enabled": true, "expiresAt": 1000 }));
    refused(&f, text(), 403, "key_expired").await;
    let edit = |s: &mut Value| {
        s["keys"] = json!([]);
        Ok::<_, ()>(())
    };
    crate::storage::update_settings(&f.state_dir, edit)
        .unwrap()
        .unwrap();
    refused(&f, text(), 401, "authentication_error").await;
}

#[tokio::test]
async fn a_paused_gateway_and_repeated_bad_keys_are_refused() {
    let f = fixture().await;
    let url = format!("{}/v1/models", f.base);
    let guess = || reqwest::Client::new().get(&url).bearer_auth("wrong").send();
    for _ in 0..30 {
        assert_eq!(guess().await.unwrap().status(), 401);
    }
    let blocked = guess().await.unwrap();
    assert_eq!(blocked.status(), 429);
    assert!(blocked.headers().contains_key("retry-after"));
    // Someone else's bad keys never lock out a good one.
    assert_eq!(f.client.get(&url).send().await.unwrap().status(), 200);

    let pause = |s: &mut Value| {
        s["enabled"] = json!(false);
        Ok::<_, ()>(())
    };
    crate::storage::update_settings(&f.state_dir, pause)
        .unwrap()
        .unwrap();
    refused(&f, chat("oa/text", json!({})), 503, "gateway_paused").await;
}

#[tokio::test]
async fn requests_per_minute_count_only_model_calls() {
    let f = fixture().await;
    // Earlier builds saved the dialog's text as it was.
    set(&f, json!({ "rpm": "2" }));
    let models = f.client.get(format!("{}/v1/models", f.base));
    assert_eq!(models.send().await.unwrap().status(), 200);
    f.json(CHAT, chat("oa/text", json!({}))).await;
    f.json(CHAT, chat("oa/text", json!({}))).await;
    let reply = f
        .client
        .post(format!("{}/v1/messages", f.base))
        .json(&chat("oa/text", json!({ "max_tokens": 5 })))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 429);
    let wait: u64 = reply.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait));
    assert_eq!(reply.json::<Value>().await.unwrap()["type"], "error");
    assert_eq!(saved(&f)["requests"], 2);
}

#[tokio::test]
async fn a_key_only_reaches_the_models_it_was_given() {
    let f = fixture().await;
    set(&f, json!({ "models": ["oa/text"] }));
    refused(&f, chat("oa/tool", json!({})), 403, "permission_error").await;
    for model in ["oa/text", "auto"] {
        let answer = f.json(CHAT, chat(model, json!({}))).await;
        assert_eq!(answer["model"], "oa/text");
    }
    let list = f.client.get(format!("{}/v1/models", f.base)).send();
    let list: Value = list.await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["auto", "oa/text"]);
}

#[tokio::test]
async fn a_token_budget_is_reserved_charged_and_saved() {
    let f = fixture().await;
    // The provider reports 11 + 6 tokens for each answer.
    set(&f, json!({ "budget": 200, "used": 100 }));
    refused(&f, chat("oa/text", json!({})), 400, "invalid_request_error").await;
    let big = chat("oa/text", json!({ "max_tokens": 150 }));
    refused(&f, big, 429, "insufficient_quota").await;
    refused(
        &f,
        chat("opencode/tool", json!({ "max_tokens": 5 })),
        400,
        "invalid_request_error",
    )
    .await;
    assert_eq!(saved(&f)["used"], 100);

    let small = chat("oa/text", json!({ "max_tokens": 40 }));
    f.json(CHAT, small.clone()).await;
    assert_eq!(saved(&f)["used"], 117);
    let (status, stream) = f
        .send(
            CHAT,
            chat("oa/text", json!({ "max_tokens": 40, "stream": true })),
        )
        .await;
    assert!(status == 200 && stream.contains("[DONE]"));
    assert_eq!(saved(&f)["used"], 134);
    refused(
        &f,
        chat("oa/text", json!({ "max_tokens": 66 })),
        429,
        "insufficient_quota",
    )
    .await;

    // An answer that outgrows its allowance is stopped, but what it used counts.
    set(&f, json!({ "budget": 10_000 }));
    let tiny = chat("oa/text", json!({ "max_tokens": 1 }));
    refused(&f, tiny, 429, "insufficient_quota").await;
    assert!(saved(&f)["used"].as_u64().unwrap() > 134);

    set(&f, json!({ "budget": 134 }));
    refused(&f, small, 429, "insufficient_quota").await;
}

#[tokio::test]
async fn tokens_per_minute_stop_the_next_request() {
    let f = fixture().await;
    set(&f, json!({ "tpm": 110 }));
    let ask = || chat("oa/text", json!({ "max_tokens": 50 }));
    f.json(CHAT, ask()).await;
    f.json(CHAT, ask()).await;
    refused(&f, ask(), 429, "rate_limit_error").await;
}

#[tokio::test]
async fn editing_a_key_resets_usage_and_replaces_the_secret() {
    let f = fixture().await;
    f.json(CHAT, chat("oa/text", json!({}))).await;
    let post = |path: &str, body: Value| {
        f.client
            .post(format!("{}{path}", f.base))
            .bearer_auth("synthetic")
            .json(&body)
            .send()
    };
    let state = f
        .client
        .get(format!("{}/admin/state", f.base))
        .bearer_auth("synthetic");
    let state: Value = state.send().await.unwrap().json().await.unwrap();
    // Shown at once, although it is saved a few seconds later.
    assert_eq!(state["settings"]["keys"][0]["used"], 17);

    let anonymous = f.client.post(format!("{}/admin/keys/update", f.base));
    let anonymous = anonymous.json(&json!({ "id": "k", "budget": 0 }));
    assert_eq!(anonymous.send().await.unwrap().status(), 401);
    let wrong = post("/admin/keys/update", json!({ "id": "k", "rpm": -4 }));
    assert_eq!(wrong.await.unwrap().status(), 400);
    let body = json!({ "id": "k", "resetUsage": true, "regenerate": true });
    let reply = post("/admin/keys/update", body).await.unwrap();
    let key = reply.json::<Value>().await.unwrap()["key"].clone();
    assert_eq!(key["used"], 0);
    refused(&f, chat("oa/text", json!({})), 401, "authentication_error").await;
    assert_eq!(saved(&f)["used"], 0);
}

#[tokio::test]
async fn waiting_requests_start_in_turn_or_give_up() {
    let gate = KeyGate::default();
    let key = ClientKey::read(&json!({ "id": "a", "limit": 1 }));
    let other = ClientKey::read(&json!({ "id": "b" }));
    let limits = json!({ "maxQueue": 1, "queueWaitMs": 20 });
    let long = Duration::from_secs(30);
    let first = gate.admit(&key, &limits, long).await.unwrap();
    // Another key is not held up by this one's limit.
    drop(gate.admit(&other, &limits, long).await.unwrap());
    let late = gate.admit(&key, &limits, long).await.err().unwrap();
    assert_eq!((late.kind, late.retry_after), ("queue_timeout", 3));

    let patient = json!({ "maxQueue": 1 });
    let waiting = gate.admit(&key, &patient, long);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut waiting)
            .await
            .is_err()
    );
    let full = gate.admit(&key, &patient, long).await.err().unwrap();
    assert_eq!(full.kind, "queue_full");
    assert_eq!((full.status.as_u16(), full.retry_after), (429, 3));
    assert_eq!(late.status.as_u16(), 429);
    drop(first);
    let second = waiting.await.unwrap();
    drop(second);
    let held = gate.admit(&key, &patient, long).await;
    assert!(held.is_ok());
    let expired = gate.admit(&key, &patient, Duration::from_millis(5)).await;
    assert_eq!(expired.err().unwrap().status, 408);
}

#[tokio::test]
async fn an_abandoned_attempt_charges_its_estimate_and_frees_the_rest() {
    let f = fixture().await;
    set(&f, json!({ "budget": 100 }));
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-api-key", SECRET.parse().unwrap());
    let key = f.keys.authorize(&f.state_dir, &headers, false).unwrap();
    let ask = json!({ "max_tokens": 80, "messages": [] });
    let hold = || {
        let names = ("oa/text", "text");
        let bound = super::native_allowance::bound("openai", names, 0, &ask, 10).unwrap();
        f.keys.reserve(&f.state_dir, &key, names, 10, Some(bound))
    };
    let first = hold().unwrap();
    assert_eq!(hold().err().unwrap().kind, "insufficient_quota");
    drop(first);
    assert_eq!(saved(&f)["used"], 10);
    hold().unwrap().settle(0);
    assert_eq!(saved(&f)["used"], 10);
}

#[test]
fn every_profile_gets_one_client_key_and_no_old_default_limits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    super::native_keys::prepare(root).unwrap();
    std::fs::write(root.join("vault.key"), [0x55u8; 32]).unwrap();
    crate::storage::save_settings(
        root,
        json!({ "providers": [], "keys": [], "maxConcurrent": 4 }),
    )
    .unwrap();
    super::native_keys::prepare(root).unwrap();
    let first = crate::storage::load_settings(root).unwrap();
    assert_eq!(first["maxConcurrent"], 0);
    assert_eq!(first["keys"][0]["limit"], 0);
    assert!(
        first["keys"][0]["value"]
            .as_str()
            .unwrap()
            .starts_with("pg_")
    );
    super::native_keys::prepare(root).unwrap();
    let again = crate::storage::load_settings(root).unwrap();
    assert_eq!(first["keys"], again["keys"]);
}

#[tokio::test]
async fn restore_requires_idle_holds_and_failure_preserves_pending_usage() {
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    for field in ["budget", "tpm"] {
        let f = fixture().await;
        set(&f, json!({ (field): 100 }));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", SECRET.parse().unwrap());
        let authorize = || f.keys.authorize(&f.state_dir, &headers, false).unwrap();
        let key = authorize();
        let reserve = |key: &ClientKey| {
            let names = ("oa/text", "text");
            let ask = json!({ "max_tokens": 90, "messages": [] });
            let bound = super::native_allowance::bound("openai", names, 0, &ask, 10).unwrap();
            f.keys.reserve(&f.state_dir, key, names, 10, Some(bound))
        };
        let used = || {
            let mut view = crate::storage::load_settings(&f.state_dir).unwrap();
            f.keys.overlay(&mut view);
            view["keys"][0]["used"].as_u64().unwrap_or_default()
        };
        let first = reserve(&key).unwrap();
        assert_eq!(first.allowance, Some(100));
        assert_eq!(
            reserve(&key).err().unwrap().status,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(used(), 0);
        let busy = f
            .keys
            .replacing(|| panic!("must not attempt a restore during dispatch"));
        assert_eq!(busy.status(), StatusCode::CONFLICT);
        first.settle(5);
        assert_eq!(used(), 5);
        let failed = f.keys.replacing(|| StatusCode::BAD_REQUEST.into_response());
        assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
        assert_eq!(used(), 5);
        f.keys.check_rate(&key).unwrap();
        set(&f, json!({ (field): 105 }));
        let current = authorize();
        reserve(&current).unwrap().settle(5);
        assert_eq!(used(), 10);
        assert_eq!(saved(&f)["used"], 10);
        let replaced = f.keys.replacing(|| StatusCode::OK.into_response());
        assert!(replaced.status().is_success());
        assert!(reserve(&current).is_err());
    }
}

fn normalized_input_tokens(request: &Value) -> u64 {
    let mut body = request.clone();
    body["stream"] = json!(true);
    body["stream_options"] = json!({"include_usage":true});
    body.to_string().encode_utf16().count().div_ceil(4) as u64
}

#[tokio::test]
async fn multi_choice_and_unbounded_requests_check_before_dispatch() {
    let f = fixture().await;
    let ask = chat("oa/text", json!({"n":2,"best_of":3,"max_tokens":100}));
    let tokens = normalized_input_tokens(&ask);
    set(&f, json!({"budget":tokens + 299}));
    refused(&f, ask, 429, "insufficient_quota").await;
    assert_eq!(f.call_count(), 0);
    set(&f, json!({"budget":1_000_000}));
    for (model, fields, message) in [
        ("oa/text", json!({}), "max_completion_tokens"),
        ("oa/text", json!({"max_output_tokens":1}), "Responses-only"),
        (
            "oa/text",
            json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://image.invalid/tiny-url"}}]}],"max_tokens":1}),
            "text-only",
        ),
        ("opencode/tool", json!({"max_tokens":1}), "bridge retries"),
    ] {
        let (status, error) = f.send(CHAT, chat(model, fields)).await;
        assert_eq!(status, 400, "{error}");
        assert!(error.contains(message), "{error}");
        assert_eq!(f.call_count(), 0);
        assert_eq!(saved(&f)["used"].as_u64().unwrap_or_default(), 0);
    }
    set(&f, json!({"budget":0}));
    f.json(CHAT, chat("oa/text", json!({}))).await;
    assert_eq!(f.call_count(), 1);
}

#[tokio::test]
async fn model_defaults_bound_usage_without_rewriting_completion_limits() {
    let f = fixture().await;
    let ask = chat("oa/bounded", json!({"max_completion_tokens":12}));
    let tokens = normalized_input_tokens(&ask);
    set(&f, json!({"budget":tokens + 12}));
    f.json(CHAT, ask).await;
    assert_eq!(f.last()["max_completion_tokens"], 12);
    let used = saved(&f)["used"].as_u64().unwrap();
    let defaults = chat("oa/bounded", json!({}));
    let total = used + normalized_input_tokens(&defaults) + 256;
    set(&f, json!({"budget":total - 1}));
    refused(&f, defaults.clone(), 429, "insufficient_quota").await;
    assert_eq!(f.call_count(), 1);
    set(&f, json!({"budget":total}));
    f.json(CHAT, defaults).await;
    assert_eq!(f.call_count(), 2);
    assert!(f.last().get("max_tokens").is_none());
    assert!(f.last().get("max_completion_tokens").is_none());
}

#[tokio::test]
async fn concurrent_budget_and_rate_requests_only_bill_actual_usage() {
    for field in ["budget", "tpm"] {
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, proceed) = tokio::sync::oneshot::channel();
        let f = super::native_protocol_tests::fixture_with_pause(Some((started, proceed))).await;
        let ask = chat("oa/text", json!({"max_tokens":100}));
        let limit = normalized_input_tokens(&ask) + 100;
        set(&f, json!({ (field):limit }));
        let race = async {
            let competing = async {
                ready.await.unwrap();
                let (status, error) = f.send(CHAT, ask.clone()).await;
                assert_eq!(status, 429, "{error}");
                assert_eq!(f.call_count(), 1);
                assert_eq!(saved(&f)["used"].as_u64().unwrap_or_default(), 0);
                assert_eq!(f.keys.replacing(|| panic!()).status(), 409);
                release.send(()).unwrap();
            };
            tokio::join!(f.json(CHAT, ask.clone()), competing);
        };
        tokio::time::timeout(Duration::from_secs(10), race)
            .await
            .unwrap();
        assert_eq!(saved(&f)["used"], 17);
        set(&f, json!({ (field):limit + 17 }));
        f.json(CHAT, ask).await;
        assert_eq!(f.call_count(), 2);
        assert_eq!(saved(&f)["used"], 34);
    }
}

#[path = "queued_key_tests.rs"]
mod queued_key_tests;

#[path = "attempt_accounting_tests.rs"]
mod attempt_accounting_tests;

#[path = "output_retry_tests.rs"]
mod output_retry_tests;

#[path = "stream_debit_tests.rs"]
mod stream_debit_tests;

#[path = "dashboard_contract_tests.rs"]
mod dashboard_contract_tests;

#[path = "key_smoke_tests.rs"]
mod key_smoke_tests;

#[path = "logbook_tests.rs"]
mod logbook_tests;
