use super::*;
use crate::gateway::native_routing::needs_of;

#[test]
fn routing_counts_tool_history_and_text_but_excludes_image_data() {
    let plain = needs_of(&json!({"messages":[{"role":"user","content":"hi"}]}));
    assert!(!plain.tools && !plain.images);
    assert_eq!(plain.tokens, 1);
    assert!(needs_of(&json!({"tools":[{"type":"function"}]})).tools);
    for msg in [
        json!({"role":"tool","content":"out"}),
        json!({"role":"assistant","tool_calls":[{"id":"c"}]}),
    ] {
        assert!(needs_of(&json!({"messages":[msg]})).tools);
    }
    let picture = needs_of(
        &json!({"messages":[{"role":"user","content":[{"type":"text","text":"what is this"},{"type":"image_url","image_url":{"url":"A".repeat(400000)}}]}]}),
    );
    assert!(picture.images);
    assert_eq!(picture.tokens, 3);
    assert_eq!(
        needs_of(&json!({"messages":[{"content":"x".repeat(4000)}]})).tokens,
        1000
    );
}

async fn setup() -> Fixture {
    let f = fixture().await;
    for id in ["oa", "opencode", "qwenwork"] {
        f.models.remove_provider(id);
    }
    for (i, id) in ["a", "b", "c"].iter().enumerate() {
        f.models.upsert(ModelRecord {
            id: format!("oa/{id}"),
            provider_id: "oa".into(),
            upstream_id: "text".into(),
            state: ModelState::Available,
            tools: i != 0,
            images: if i == 0 { Some(false) } else { None },
            context: if i == 1 { 500 } else { 0 },
            priority: i as i64 + 1,
            score: 60,
            ..Default::default()
        });
    }
    crate::storage::update_settings(&f.state_dir, |s| {
        s["strategy"] = json!("single");
        s["chains"] = json!([
            {"id":"1","name":"mine","enabled":true,"models":["oa/a","oa/b"]},
            {"id":"2","name":"viaauto","enabled":true,"models":["auto"]},
            {"id":"3","name":"team","enabled":true,"models":["oa/b","auto","oa/b"]}
        ]);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    f
}
async fn preview(f: &Fixture, model: &str, tools: bool) -> Value {
    let calls = f.call_count();
    let result: Value = f
        .client
        .post(format!("{}/admin/route-preview", f.base))
        .bearer_auth("synthetic")
        .json(&json!({"model":model,"tools":tools}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result["sent"], false);
    assert_eq!(f.call_count(), calls);
    result
}
async fn ask(f: &Fixture, model: &str, tools: bool, content: Value, expected: &str, skipped: &str) {
    let mut body = json!({"model":model,"messages":[{"role":"user","content":content}]});
    if tools {
        body["tools"] = json!([{"type":"function","function":{"name":"hello","parameters":{"type":"object","properties":{}}}}]);
    }
    let r = f
        .client
        .post(format!("{}/v1/chat/completions", f.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    if !r.status().is_success() {
        panic!("{}", r.text().await.unwrap())
    }
    assert_eq!(r.headers()["x-polygate-model"], expected, "{model}");
    assert_eq!(
        r.headers()
            .get("x-polygate-skipped")
            .map(|v| v.to_str().unwrap())
            .unwrap_or(""),
        skipped,
        "{model}"
    );
    r.bytes().await.unwrap();
}
#[tokio::test]
async fn preview_agrees_with_inference_on_tools_and_explicit_models() {
    let f = setup().await;
    for (model, tools, winner, skip) in [
        ("auto", true, "oa/b", "oa/a (no tool support)"),
        ("auto", false, "oa/a", ""),
        ("oa/a", true, "oa/a", ""),
        ("mine", true, "oa/a", ""),
        ("viaauto", true, "oa/b", "oa/a (no tool support)"),
        ("text", false, "oa/a", ""),
        ("team", false, "oa/b", ""),
    ] {
        let p = preview(&f, model, tools).await;
        assert_eq!(p["steps"][0]["model"], winner, "{p}");
        let reasons: Vec<_> = p["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["status"] == "skip")
            .map(|s| {
                format!(
                    "{} ({})",
                    s["model"].as_str().unwrap(),
                    s["reason"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(reasons.join(","), skip);
        if model == "team" {
            assert_eq!(
                p["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v["model"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["oa/b", "oa/a", "oa/c"]
            );
        }
        ask(&f, model, tools, json!("hi"), winner, skip).await;
    }
}
#[tokio::test]
async fn automatic_capability_filters_relax_only_when_nothing_matches() {
    let f = setup().await;
    ask(&f,"auto",false,json!([{"type":"text","text":"see"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]),"oa/b","oa/a (text only)").await;
    ask(
        &f,
        "auto",
        false,
        json!("x".repeat(4000)),
        "oa/a",
        "oa/b (context too small)",
    )
    .await;
    for mut row in f.models.all() {
        row.tools = false;
        f.models.upsert(row);
    }
    let before = f.call_count();
    ask(&f, "auto", true, json!("hi"), "oa/a", "").await;
    assert_eq!(f.call_count(), before + 1);
}
#[tokio::test]
async fn disabled_provider_returns_model_not_found_before_dispatch() {
    let f = setup().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["providers"][0]["enabled"] = json!(false);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let (status, body) = f
        .send(
            "/v1/chat/completions",
            json!({"model":"oa/a","messages":[{"role":"user","content":"hi"}]}),
        )
        .await;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"]["type"],
        "model_not_found"
    );
    assert_eq!(f.call_count(), 0);
}
