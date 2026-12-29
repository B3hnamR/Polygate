use super::*;
const PATH: &str = "/v1/chat/completions";
fn ask(name: &str) -> Value {
    json!({"model":name,"messages":[{"role":"user","content":"hello"}]})
}
async fn edit(f: &Fixture, op: &str, body: Value, status: u16) -> Value {
    let r = f
        .client
        .post(format!("{}/admin/chains/{op}", f.base))
        .bearer_auth("synthetic")
        .json(&body)
        .send()
        .await
        .unwrap();
    let code = r.status().as_u16();
    let reply: Value = r.json().await.unwrap();
    assert_eq!(code, status, "{reply}");
    reply
}
async fn save(f: &Fixture, n: &str, models: Value) -> Value {
    edit(f, "save", json!({"name":n,"models":models}), 200).await["chain"].clone()
}
async fn listed(f: &Fixture, name: &str) -> bool {
    let v: Value = f
        .client
        .get(format!("{}/v1/models", f.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["owned_by"] == "polygate-chain" && m["id"] == name)
}
async fn setup() -> Fixture {
    let f = fixture().await;
    for id in ["gone", "blocked"] {
        f.models.upsert(ModelRecord {
            id: format!("oa/{id}"),
            provider_id: "oa".into(),
            upstream_id: id.into(),
            state: ModelState::Available,
            ..Default::default()
        });
    }
    crate::storage::update_settings(&f.state_dir, |s| {
        s["retries"] = json!(0);
        s["cooldowns"] = json!(true);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    f
}
#[tokio::test]
async fn invalid_chains_cannot_change_saved_settings() {
    let f = setup().await;
    let before = crate::storage::load_settings(&f.state_dir).unwrap();
    for (name, steps, reason) in [
        ("Bad Name!", json!(["oa/text"]), "letters"),
        ("auto", json!(["oa/text"]), "built in"),
        ("oa/text", json!(["oa/text"]), "letters"),
        ("text", json!(["oa/text"]), "already called"),
        ("empty", json!([]), "at least"),
        ("typo", json!(["oa/missing"]), "not a model"),
        ("dup", json!(["oa/text", "oa/text"]), "twice"),
        ("long", json!(vec!["oa/text"; 9]), "eight"),
    ] {
        let r = edit(&f, "save", json!({"name":name,"models":steps}), 400).await;
        assert!(
            r["error"]["message"].as_str().unwrap().contains(reason),
            "{r}"
        );
    }
    assert_eq!(crate::storage::load_settings(&f.state_dir).unwrap(), before);
}
#[tokio::test]
async fn chain_save_edit_disable_and_delete_are_visible_to_clients() {
    let f = setup().await;
    let mut c = save(&f, "My-Coding", json!(["oa/blocked", "auto:fast"])).await;
    assert_eq!(c["name"], "my-coding");
    assert!(listed(&f, "my-coding").await);
    edit(
        &f,
        "save",
        json!({"name":"my-coding","models":["oa/text"]}),
        400,
    )
    .await;
    c["enabled"] = json!(false);
    c["models"] = json!(["oa/gone", "auto"]);
    edit(&f, "save", c.clone(), 200).await;
    assert!(!listed(&f, "my-coding").await);
    assert_eq!(f.send(PATH, ask("my-coding")).await.0, 404);
    assert_eq!(f.call_count(), 0);
    c["enabled"] = json!(true);
    edit(&f, "save", c.clone(), 200).await;
    let mut text = f.models.get("oa/text").unwrap();
    text.priority = 0;
    f.models.upsert(text);
    let r = f
        .client
        .post(format!("{}{PATH}", f.base))
        .json(&ask("my-coding"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-polygate-skipped"], "oa/gone (404)");
    assert_eq!(f.requests()[0]["model"], "gone");
    let rows = crate::storage::load_settings(&f.state_dir).unwrap();
    assert_eq!(rows["chains"], json!([c]));
    edit(&f, "delete", c.clone(), 200).await;
    assert!(!listed(&f, "my-coding").await);
    edit(&f, "delete", c, 404).await;
}
#[tokio::test]
async fn chain_skips_refusals_in_order_and_reports_the_answering_model() {
    let f = setup().await;
    save(
        &f,
        "walk",
        json!(["oa/blocked", "oa/gone", "oa/busy", "oa/text"]),
    )
    .await;
    let r = f
        .client
        .post(format!("{}{PATH}", f.base))
        .json(&ask("walk"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-polygate-model"], "oa/text");
    assert_eq!(r.headers()["x-polygate-chain"], "walk");
    assert_eq!(
        r.headers()["x-polygate-skipped"],
        "oa/blocked (403), oa/gone (404), oa/busy (429)"
    );
    assert_eq!(
        r.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
        "hello"
    );
    assert_eq!(
        f.requests()
            .iter()
            .map(|m| m["model"].clone())
            .collect::<Vec<_>>(),
        ["blocked", "gone", "busy", "text"]
    );
    assert!(
        f.state
            .events
            .query(None, None, 50)
            .iter()
            .any(|e| e.message.contains("walk") && e.message.contains("skipped"))
    );
}
#[tokio::test]
async fn chain_enforces_grants_cooldowns_and_caller_errors() {
    for mode in ["limited", "rest", "bad"] {
        let f = setup().await;
        let first = if mode == "bad" {
            "oa/denied"
        } else {
            "oa/busy"
        };
        save(&f, "example", json!([first, "oa/text", "oa/tool"])).await;
        if mode == "limited" {
            crate::storage::update_settings(&f.state_dir, |s| {
                s["keys"][0]["models"] = json!(["oa/text"]);
                Ok::<_, ()>(())
            })
            .unwrap()
            .unwrap();
        } else if mode == "rest" {
            let mut row = f.models.get(first).unwrap();
            row.cooldown_until = 4e12;
            f.models.upsert(row);
        }
        let r = f
            .client
            .post(format!("{}{PATH}", f.base))
            .json(&ask("example"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), if mode == "bad" { 400 } else { 200 });
        assert_eq!(f.call_count(), 1);
        assert_eq!(
            f.last()["model"],
            if mode == "bad" { "denied" } else { "text" }
        );
        assert!(!r.headers().contains_key("x-polygate-skipped"));
    }
}
#[tokio::test]
async fn failed_chain_reports_last_error_then_explains_unavailability() {
    let f = setup().await;
    save(&f, "allbad", json!(["oa/gone", "oa/blocked"])).await;
    assert_eq!(f.send(PATH, ask("allbad")).await.0, 403);
    assert_eq!(f.call_count(), 2);
    let (status, reply) = f.send(PATH, ask("allbad")).await;
    assert!(
        status >= 429 && reply.contains("allbad"),
        "{status} {reply}"
    );
    assert_eq!(f.call_count(), 2);
}
