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
    let p = preview(&f, "auto", true).await;
    assert_eq!(p["steps"][0]["model"], "oa/a");
    assert!(p["summary"].as_str().unwrap().contains("oa/a"));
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

async fn check_preview(f: &Fixture, body: Value, token: &str, status: u16) -> Value {
    let resp = f
        .client
        .post(format!("{}/admin/route-preview", f.base))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), status);
    assert_eq!(f.call_count(), 0);
    if status == 200 {
        resp.json().await.unwrap()
    } else {
        Value::Null
    }
}

#[tokio::test]
async fn previews_normalize_client_requests_and_require_admin_access() {
    let f = setup().await;
    for (protocol, body) in [
        ("completions", json!({"prompt":"hello"})),
        (
            "chat",
            json!({"messages":[{"role":"user","content":"hello"}]}),
        ),
        ("responses", json!({"input":"hello"})),
        (
            "anthropic",
            json!({"messages":[{"role":"user","content":"hello"}],"max_tokens":12}),
        ),
    ] {
        let p = check_preview(
            &f,
            json!({"model":"oa/b","protocol":protocol,"request":body}),
            "synthetic",
            200,
        )
        .await;
        assert_eq!(p["needs"]["tokens"], 2, "{p}");
        assert_eq!(p["sent"], false);
    }
    check_preview(
        &f,
        json!({"protocol":"completions","request":{"model":"auto","prompt":""}}),
        "synthetic",
        400,
    )
    .await;
    check_preview(&f, json!({"keyId":"unknown"}), "synthetic", 404).await;
    check_preview(&f, json!({"model":"auto"}), "wrong", 401).await;
    let p = preview(&f, "no/such", false).await;
    assert_eq!(p["steps"][0]["status"], "skip");
    assert!(
        p["steps"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("does not know")
    );
    let p = check_preview(
        &f,
        json!({"model":"auto","images":true,"tokens":400000}),
        "synthetic",
        200,
    )
    .await;
    assert_eq!(p["needs"]["tokens"], 400000);
    assert_eq!(p["steps"][0]["model"], "oa/c");
    assert!(p["steps"].as_array().unwrap().iter().any(|v| {
        v["reason"]
            .as_str()
            .is_some_and(|s| s.contains("400,000 tokens"))
    }));
}

#[tokio::test]
async fn previews_resolve_priority_before_grants_and_keep_chain_positions() {
    let f = setup().await;
    let mut model = f.models.get("oa/b").unwrap();
    model.priority = 0;
    f.models.upsert(model);
    crate::storage::update_settings(&f.state_dir,|s|{
        s["keys"][0]["models"]=json!(["oa/a"]);
        s["keys"][0]["enabled"]=json!(false);
        s["chains"]=json!([{"name":"mine","enabled":true,"models":["oa/a","oa/a","oa/b"]},{"name":"off","enabled":false,"models":["oa/a"]}]);
        Ok::<_,()>(())
    }).unwrap().unwrap();
    assert_eq!(
        preview(&f, "text", false).await["steps"][0]["model"],
        "oa/b"
    );
    assert_eq!(
        preview(&f, "oa/a", false).await["steps"][0]["model"],
        "oa/a"
    );
    let denied = check_preview(&f, json!({"model":"text","keyId":"k"}), "synthetic", 200).await;
    assert_eq!(denied["steps"][0]["status"], "skip", "{denied}");
    assert!(denied["notes"].to_string().contains("switched off"));
    let p = preview(&f, "mine", false).await;
    assert!(p["key"].is_null());
    let statuses = |p: &Value| {
        p["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["status"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(statuses(&p), ["try", "skip", "backup"]);
    let p = check_preview(&f, json!({"model":"mine","keyId":"k"}), "synthetic", 200).await;
    assert_eq!(statuses(&p), ["try", "skip", "skip"]);
    let off = preview(&f, "off", false).await;
    assert_eq!(statuses(&off), ["skip"]);
    assert!(off["summary"].as_str().unwrap().contains("No model"));
}

#[tokio::test]
async fn previews_match_scoped_qwenwork_aliases_without_exposing_the_prompt() {
    let f = setup().await;
    f.models.upsert(ModelRecord {
        id: "qwenwork/id".into(),
        provider_id: "qwenwork".into(),
        upstream_id: "qwen3.8-flash".into(),
        name: "Display name".into(),
        state: ModelState::Available,
        ..Default::default()
    });
    for alias in [
        "QWENWORK:Flash",
        "qwenwork/display NAME",
        "qwenwork:QWEN3.8-FLASH",
    ] {
        let p = check_preview(
            &f,
            json!({"model":alias,"protocol":"completions","request":{"prompt":"secret-prompt"}}),
            "synthetic",
            200,
        )
        .await;
        assert_eq!(p["steps"][0]["model"], "qwenwork/id");
        assert!(!p.to_string().contains("secret-prompt"));
    }
}

#[tokio::test]
async fn preview_and_dispatch_reach_a_fourth_model_after_unavailable_routes() {
    let f = setup().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        let mut good = s["providers"][0].clone();
        good["id"] = json!("ok");
        s["providers"].as_array_mut().unwrap().push(good);
        s["providers"][0]["routes"] = json!({"ids":["missing"]});
        s["providers"][0]["routeId"] = json!("missing");
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    f.models.upsert(ModelRecord {
        id: "ok/text".into(),
        provider_id: "ok".into(),
        upstream_id: "text".into(),
        state: ModelState::Available,
        priority: 4,
        ..Default::default()
    });
    let p = preview(&f, "auto", false).await;
    assert_eq!(p["steps"][3]["status"], "try", "{p}");
    assert_eq!(p["steps"][3]["model"], "ok/text");
    ask(&f, "auto", false, json!("hi"), "ok/text", "oa/a,oa/b,oa/c").await;
}

#[tokio::test]
async fn preview_uses_composed_tools_and_the_selected_client_key() {
    let f = setup().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["keys"][0]["models"] = json!(["oa/c"]);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let messages = json!([{"role":"user","content":"x".repeat(8000)}]);
    let params = json!({"type":"object","properties":{}});
    for (protocol, tool) in [
        (
            "chat",
            json!({"type":"function","function":{"name":"x","parameters":params}}),
        ),
        (
            "anthropic",
            json!({"name":"x","description":"x","input_schema":params}),
        ),
    ] {
        let p=check_preview(&f,json!({"model":"auto","keyId":"k","protocol":protocol,"request":{"messages":messages,"tools":[tool],"max_tokens":5}}),"synthetic",200).await;
        assert_eq!(p["needs"]["tools"], true);
        assert!(p["needs"]["tokens"].as_u64().unwrap() > 1900);
        assert!(p["summary"].to_string().contains("oa/c"));
        assert!(
            p["steps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["model"] == "oa/a"
                    && v["status"] == "skip"
                    && v["reason"] == "this client key does not allow that model")
        );
    }
    check_preview(&f, json!({"request":{"nothing":true}}), "synthetic", 400).await;
}

#[tokio::test]
async fn preview_explains_pinned_route_failure_and_grant_before_backup_without_sending() {
    let f = setup().await;
    let mut m = f.models.get("oa/a").unwrap();
    m.id = "rest/a".into();
    m.provider_id = "rest".into();
    f.models.upsert(m);
    crate::storage::update_settings(&f.state_dir,|s|{
 s["providers"][0]["routes"]=json!({"ids":["relay"]});
 s["providers"].as_array_mut().unwrap().push(json!({"id":"rest","kind":"openai","enabled":true,"routes":{"ids":["paused"]}}));
 s["routes"]=json!([{"id":"paused","kind":"proxy","cooldownUntil":4102444800000u64,"enabled":true},{"id":"relay","kind":"relay","enabled":true,"name":"Vercel relay fra1","url":"https://relay.example.test"}]);
 s["keys"][0]["models"]=json!(["rest/a","oa/b"]);
 s["keys"][0]["name"]=json!("VS Code");
 s["chains"]=json!([{"name":"mine","enabled":true,"models":["rest/a","oa/b","oa/c"]}]);
 Ok::<_,()>(())
 }).unwrap().unwrap();
    for restricted in [true, false] {
        let mut ask = json!({"model":"mine"});
        if restricted {
            ask["keyId"] = json!("k");
        }
        let p = check_preview(&f, ask, "synthetic", 200).await;
        assert_eq!(p["kind"], "chain");
        assert_eq!(p["request"], "mine");
        assert_eq!(p["sent"], false);
        let steps = &p["steps"];
        assert_eq!(steps[0]["status"], "skip", "{p}");
        let reason = steps[0]["reason"].as_str().unwrap();
        assert!(
            reason.contains("its configured route is unavailable")
                && reason.contains("resting after errors"),
            "{p}"
        );
        assert_eq!(steps[1]["status"], "try");
        assert_eq!(steps[1]["via"], "Vercel relay fra1");
        assert_eq!(
            p["summary"],
            "Would try oa/b first, through Vercel relay fra1."
        );
        if restricted {
            assert_eq!(p["key"], "VS Code");
            assert_eq!(steps[2]["status"], "skip");
            assert_eq!(
                steps[2]["reason"],
                "this client key does not allow that model"
            );
        } else {
            assert!(p["key"].is_null());
            assert_eq!(steps[2]["status"], "backup");
        }
        assert_eq!(f.call_count(), 0);
    }
}

#[tokio::test]
async fn auto_dispatch_skips_paused_provider_and_reports_final_resting_route() {
    for all in [false, true] {
        let f = setup().await;
        let mut good = f.models.get("oa/b").unwrap();
        good.id = "ok/text".into();
        good.provider_id = "ok".into();
        good.priority = 100;
        f.models.upsert(good);
        crate::storage::update_settings(&f.state_dir, |s| {
            let mut p = s["providers"][0].clone();
            p["id"] = json!("ok");
            let pins = json!({"ids":["cool"]});
            if all {
                p["routes"] = pins.clone();
            }
            s["providers"] = json!([s["providers"][0].clone(), p]);
            s["providers"][0]["routes"] = pins;
            s["routes"].as_array_mut().unwrap().push(
                json!({"id":"cool","enabled":true,"kind":"proxy","cooldownUntil":4102444800000u64}),
            );
            Ok::<_, ()>(())
        })
        .unwrap()
        .unwrap();
        let response = f
            .client
            .post(format!("{}/v1/chat/completions", f.base))
            .json(&json!({"model":"auto","messages":[{"role":"user","content":"hi"}]}))
            .send()
            .await
            .unwrap();
        if all {
            assert_eq!(response.status(), 503);
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("resting after errors")
            );
            assert_eq!(f.call_count(), 0);
        } else {
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["x-polygate-model"], "ok/text");
            let body = response.json::<Value>().await.unwrap();
            assert!(
                body["choices"][0]["message"]["content"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            );
            assert_eq!(f.call_count(), 1);
        }
    }
}

#[tokio::test]
async fn aliases_skip_disabled_providers_and_rank_available_rows_before_applying_grants() {
    let f = setup().await;
    let mut disabled = f.models.get("oa/a").unwrap();
    disabled.provider_id = "off".into();
    disabled.id = "off/a".into();
    disabled.priority = 0;
    f.models.upsert(disabled);
    crate::storage::update_settings(&f.state_dir, |s| {
        s["providers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"off","kind":"openai","enabled":false}));
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(
        preview(&f, "text", false).await["steps"][0]["model"],
        "oa/a"
    );
    ask(&f, "text", false, json!("hi"), "oa/a", "").await;
    let denied = f
        .send(
            "/v1/chat/completions",
            json!({"model":"off/a","messages":[{"role":"user","content":"hi"}]}),
        )
        .await;
    assert_eq!(denied.0, 404);
    let mut cooling = f.models.get("oa/a").unwrap();
    cooling.cooldown_until = 4102444800000.0;
    f.models.upsert(cooling);
    assert_eq!(
        preview(&f, "text", false).await["steps"][0]["model"],
        "oa/b"
    );
    ask(&f, "text", false, json!("hi"), "oa/b", "").await;
    assert_eq!(f.call_count(), 2);
}

#[tokio::test]
async fn auto_retires_gone_model_and_answers_with_the_next_candidate() {
    let f = setup().await;
    let mut gone = f.models.get("oa/a").unwrap();
    gone.upstream_id = "gone".into();
    f.models.upsert(gone);
    let response = f
        .json(
            "/v1/chat/completions",
            json!({"model":"auto","messages":[{"role":"user","content":"hi"}]}),
        )
        .await;
    assert_eq!(
        f.requests()
            .iter()
            .map(|row| row["model"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["gone", "text"]
    );
    assert_eq!(response["choices"][0]["message"]["content"], "hello");
    assert_eq!(f.models.get("oa/a").unwrap().state, ModelState::Unavailable);
}

#[tokio::test]
async fn collected_chat_allows_sustained_output_and_returns_504_on_silence() {
    let f = setup().await;
    crate::storage::update_settings(&f.state_dir, |s| {
        s["timeoutMs"] = json!(1000);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    for (model, expected) in [("drip", 200), ("stall", 504)] {
        let id = format!("oa/{model}");
        f.models.upsert(ModelRecord {
            id: id.clone(),
            provider_id: "oa".into(),
            upstream_id: model.into(),
            state: ModelState::Available,
            ..Default::default()
        });
        let start = std::time::Instant::now();
        let request =
            json!({"model":id,"messages":[{"role":"user","content":"hi"}],"stream":false});
        let (status, reply) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            f.send("/v1/chat/completions", request),
        )
        .await
        .unwrap();
        assert_eq!(status, expected, "{reply}");
        assert!(start.elapsed().as_millis() >= 1000);
        assert!(
            reply.contains(if model == "stall" {
                "stopped responding"
            } else {
                "part 5"
            }),
            "{reply}"
        );
    }
}

#[tokio::test]
async fn large_auto_catalog_reports_the_same_winner_and_bounds_skips() {
    let f = setup().await;
    for position in [16, 41, 30, 0] {
        f.models.remove_provider("oa");
        for i in 1..=45 {
            f.models.upsert(ModelRecord {
                id: format!("oa/m{i:02}"),
                upstream_id: "text".into(),
                provider_id: "oa".into(),
                state: ModelState::Available,
                tools: i == position,
                priority: i,
                score: 60,
                ..Default::default()
            });
        }
        let winner = format!("oa/m{:02}", position.max(1));
        let p = preview(&f, "auto", true).await;
        let steps = p["steps"].as_array().unwrap();
        assert!(steps.len() <= 25);
        assert!(steps.iter().any(|row| row["status"] == "try" && row["model"] == winner));
        let notes = p["notes"].to_string();
        assert!(notes.contains("more models were checked"));
        let mut skips = vec![];
        if position != 0 {
            assert!(!notes.contains("tried anyway"));
            for i in 1..=10 {
                skips.push(format!("oa/m{i:02} (no tool support)"));
            }
            skips.push("+34 more".into());
        }
        ask(&f, "auto", true, json!("hi"), &winner, &skips.join(", ")).await;
    }
}
