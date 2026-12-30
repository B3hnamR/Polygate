use super::{
    model_registry::{ModelRecord, ModelState},
    native_protocol_tests::fixture,
    native_readiness::evaluate,
};
use serde_json::{Value, json};
fn config() -> Value {
    json!({"enabled":true,"providers":[{"id":"p","name":"readiness-regression","kind":"openai","enabled":true}],
"keys":[{"id":"ok","enabled":true,"value":"synthetic"}],"routeId":"direct","routes":[{"id":"direct","kind":"direct","enabled":true}]})
}
fn model(id: &str) -> ModelRecord {
    let (provider, up) = id.split_once('/').unwrap();
    ModelRecord {
        id: id.into(),
        provider_id: provider.into(),
        upstream_id: up.into(),
        state: ModelState::Available,
        tools: false,
        ..Default::default()
    }
}
fn report(s: &Value) -> Value {
    evaluate(s, &[model("p/first"), model("p/later")], 100, false, vec![])
}
fn item<'a>(r: &'a Value, id: &str) -> Option<&'a Value> {
    r["checklist"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
}

#[test]
fn readiness_intersects_model_routes_with_active_key_grants() {
    let mut s = config();
    assert_eq!(report(&s)["checklist"], json!([]));
    s["keys"][0]["models"] = json!(["missing/model"]);
    let blocked = report(&s);
    assert_eq!(blocked["state"], "attention");
    assert_eq!(blocked["issues"][0]["code"], "no_allowed_model");
    assert_eq!(blocked["issues"][0]["page"], "Settings");
    assert!(
        blocked["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("allow-lists")
    );
    s["keys"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"second","value":"key","models":["p/first"]}));
    assert_eq!(report(&s)["ready"], true);
    s["rotate"] = json!(true);
    s["routeId"] = json!("only");
    s["routes"] = json!([{"id":"only","kind":"proxy","url":"http://127.0.0.1:8080","enabled":true,"models":["p/later"]}]);
    let blocked = report(&s);
    assert_eq!(blocked["issues"][0]["code"], "no_route", "{blocked}");
    assert!(
        blocked["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("All configured routes are unavailable")
    );
    s["keys"][1]["models"] = json!(["p/later"]);
    assert_eq!(report(&s)["ready"], true);
    s["keys"][1]["models"] = json!([]);
    assert_eq!(report(&s)["issues"], json!([]));
}
#[test]
fn disabled_expired_and_spent_keys_do_not_supply_grants() {
    let mut s = config();
    s["keys"] = json!([{"id":"off","enabled":false,"value":"a"},{"id":"spent","value":"b","budget":10,"used":10},{"id":"expired","value":"c","expiresAt":1},{"id":"limited","value":"d","models":["unknown"]}]);
    let r = report(&s);
    assert_eq!(r["issues"][0]["code"], "no_allowed_model");
    assert!(item(&r, "key:off").is_none());
    assert!(item(&r, "key:expired").is_some());
    assert!(
        item(&r, "key:spent").unwrap()["title"]
            .as_str()
            .unwrap()
            .contains("used up its token budget")
    );
    s["keys"][3]["models"] = json!([]);
    assert_eq!(report(&s)["ready"], true);
    s["keys"][3]["enabled"] = json!(false);
    let r = report(&s);
    let warning = item(&r, "no_key").unwrap();
    assert_eq!(warning["severity"], "blocking");
    assert_eq!(warning["page"], "Settings");
    assert_eq!(warning["title"], "No client key can be used");
}
#[test]
fn readiness_matches_qualified_and_upstream_grants_without_suffix_collisions() {
    let mut s = config();
    let models = [model("p/vendor/model")];
    for (name, allowed) in [
        ("other/vendor/model", false),
        ("model", false),
        ("vendor/model", true),
        ("p/vendor/model", true),
    ] {
        s["keys"][0]["models"] = json!([name]);
        s["keys"][0]["modelGrantKinds"] = json!({"vendor/model":"upstream"});
        assert_eq!(
            evaluate(&s, &models, 100, false, vec![])["ready"],
            allowed,
            "{name}"
        );
    }
    s["providers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"q","enabled":true,"kind":"openai"}));
    let mut first = model("p/vendor/model");
    first.state = ModelState::Unavailable;
    let pair = [first, model("q/p/vendor/model")];
    assert_eq!(
        evaluate(&s, &pair, 100, false, vec![])["issues"][0]["code"],
        "no_allowed_model"
    );
    s["keys"][0]["models"] = json!(["q/p/vendor/model"]);
    assert_eq!(evaluate(&s, &pair, 100, false, vec![])["ready"], true);
}
#[test]
fn paused_and_warming_diagnostics_and_stable_provider_warnings() {
    let mut s = config();
    assert_eq!(
        evaluate(&s, &[], 100, false, vec![])["issues"][0]["code"],
        "no_models"
    );
    assert_eq!(evaluate(&s, &[], 100, true, vec![])["issues"], json!([]));
    let mut no_keys = s.clone();
    no_keys["keys"] = json!([]);
    let issues = report(&no_keys)["issues"].clone();
    assert_eq!(issues.as_array().unwrap().len(), 1);
    assert_eq!(issues[0]["code"], "no_key");
    no_keys["routes"] = json!([]);
    assert_eq!(report(&no_keys)["issues"][1]["code"], "no_route");
    let mut m = model("p/first");
    m.cooldown_until = 200.;
    assert_eq!(
        evaluate(&s, &[m], 100, false, vec![])["issues"][0]["code"],
        "models_resting"
    );
    s["providers"][0]["routes"] = json!({"ids":["direct"],"paused":["direct"]});
    let r = report(&s);
    assert_eq!(r["issues"][0]["code"], "no_route");
    assert!(
        r["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Every route of readiness-regression is paused")
    );
    assert_eq!(s["providers"][0]["routes"]["paused"], json!(["direct"]));
    s["providers"][0]["routes"] = json!({"ids":["gone"]});
    s["routes"][0]["enabled"] = json!(false);
    let r = report(&s);
    assert_eq!(r, report(&s));
    assert_eq!(r["checklist"][0]["severity"], "blocking");
    let missing = item(&r, "missing:p").unwrap();
    assert_eq!(missing["page"], "Providers");
    assert_eq!(missing["severity"], "warning");
    for i in r["checklist"].as_array().unwrap() {
        let endpoint = i["fix"]["endpoint"].as_str().unwrap_or("");
        assert!(!endpoint.contains("toggle") && !endpoint.contains("enable"));
    }
    assert_eq!(s["routes"][0]["enabled"], false);
    s["keys"] = json!([]);
    assert_eq!(report(&s)["issues"].as_array().unwrap().len(), 2);
    s["enabled"] = json!(false);
    assert_eq!(report(&s)["state"], "paused");
    assert_eq!(report(&s)["issues"], json!([]));
    s["enabled"] = json!(true);
    s["providers"] = json!([]);
    assert_eq!(report(&s)["issues"][0]["code"], "no_provider");
}
#[test]
fn checklist_limits_warp_to_assigned_routes_and_offers_resume() {
    let mut s = config();
    s["routes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"warp","id":"warp","enabled":true,"connected":false}));
    assert!(item(&report(&s), "warp_down").is_none());
    s["providers"][0]["routes"] = json!({"ids":["warp","direct"]});
    assert_eq!(
        item(&report(&s), "warp_down").unwrap()["fix"]["endpoint"],
        "/admin/warp/connect"
    );
    s["warp"] = json!({"engine":"disabled"});
    assert!(item(&report(&s), "warp_down").is_none());
    s["providers"][0]["routes"] = json!({"ids":["direct"]});
    s["routes"][0]["cooldownUntil"] = json!(120000);
    let r = report(&s);
    assert_eq!(r["issues"][0]["code"], "no_route");
    let fix = &item(&r, "rest:direct").unwrap()["fix"];
    assert_eq!(fix["endpoint"], "/admin/routes/resume");
    assert_eq!(fix["body"]["id"], "direct");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [48u8; 32]).unwrap();
    crate::storage::save_settings(root, s).unwrap();
    assert_eq!(
        super::route_edit::save(root, "/admin/routes/resume", &fix["body"]).status(),
        200
    );
    let recovered = report(&crate::storage::load_settings(root).unwrap());
    assert!(item(&recovered, "rest:direct").is_none());
    assert_eq!(recovered["ready"], true);
}
#[tokio::test]
async fn acknowledgement_derives_current_warning_text_and_refuses_blockers() {
    let f = fixture().await;
    let root = &f.state.backend.state_dir;
    let saved = || crate::storage::load_settings(root).unwrap();
    let provider = json!({"id":"oa","name":"OpenAI","enabled":true});
    let refresh = |msg: &str| {
        f.state
            .models
            .record_catalog(std::slice::from_ref(&provider), &[format!("oa: {msg}")])
    };
    let current = || {
        let s = saved();
        evaluate(
            &s,
            &f.state.models.all(),
            100,
            false,
            f.state.models.catalog_issues(&s),
        )
    };
    let ack = |doc: Value| {
        super::admin_write::handle_checklist_ack(&f.state, doc.to_string().as_bytes()).status()
    };
    refresh("HTTP 503");
    assert_eq!(
        item(&current(), "catalog:oa").unwrap()["fix"]["endpoint"],
        "/admin/discover"
    );
    assert_eq!(ack(json!({"id":"catalog:oa","detail":"forged"})), 200);
    refresh("HTTP 503");
    assert!(item(&current(), "catalog:oa").is_none());
    assert_eq!(current()["acknowledged"], 1);
    refresh("HTTP 502");
    assert!(item(&current(), "catalog:oa").is_some());
    assert_eq!(current()["acknowledged"], 0);
    assert_eq!(ack(json!({"id":"catalog:oa"})), 200);
    assert_eq!(ack(json!({"clear":true})), 200);
    assert!(item(&current(), "catalog:oa").is_some());
    assert_eq!(ack(json!({"id":"unknown"})), 404);
    f.state.models.record_catalog(&[provider], &[]);
    assert!(item(&current(), "catalog:oa").is_none());
    let mut s = saved();
    s["providers"] = json!([]);
    crate::storage::save_settings(root, s).unwrap();
    assert_eq!(ack(json!({"id":"no_provider"})), 400);
    assert!(item(&current(), "no_provider").is_some());
}

#[test]
fn readiness_previews_never_take_a_global_or_provider_turn() {
    let cursor = std::sync::atomic::AtomicUsize::new(0);
    let mut s = config();
    s["strategy"] = json!("round_robin");
    s["rotate"] = json!(true);
    s["routeId"] = json!("a");
    s["routes"] = json!([{"id":"a","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8001"},{"id":"b","kind":"proxy","enabled":true,"url":"http://127.0.0.1:8002"}]);
    s["providers"][0]["id"] = json!("preview-ready");
    let models = [model("preview-ready/m")];
    for pinned in [false, true] {
        if pinned {
            s["providers"][0]["routes"] = json!({"ids":["a","b"],"spread":true});
        }
        let before = s.clone();
        let next = |peek| {
            super::native_route_plan::plan(
                &s,
                &s["providers"][0],
                "openai",
                100,
                &cursor,
                &models[0].id,
                peek,
            )
            .unwrap()[0]
                .clone()
        };
        let expected = next(true);
        for _ in 0..3 {
            assert_eq!(
                super::native_readiness::evaluate_at(&s, &models, 100, false, vec![], &cursor)["ready"],
                true
            );
        }
        assert_eq!(s, before);
        assert_eq!(next(false), expected);
        assert_ne!(next(true), expected);
    }
}

#[test]
fn readiness_distinguishes_paused_missing_providers_and_unusable_keys() {
    let mut s = config();
    let ok = report(&s);
    assert_eq!(ok["state"], "ready");
    assert_eq!(ok["ready"], true);
    assert_eq!(ok["issues"], json!([]));
    s["enabled"] = json!(false);
    let paused = report(&s);
    assert_eq!(paused["ready"], false);
    assert_eq!(paused["state"], "paused");
    s["enabled"] = json!(true);
    for key in [
        json!({"enabled":false}),
        json!({"enabled":true,"budget":10,"used":10}),
    ] {
        s["keys"][0] = key;
        s["keys"][0]["id"] = json!("client");
        s["keys"][0]["value"] = json!("synthetic");
        let r = report(&s);
        assert_eq!(r["state"], "attention");
        assert_eq!(r["issues"].as_array().unwrap().len(), 1);
        assert_eq!(r["issues"][0]["code"], "no_key");
        assert_eq!(r["issues"][0]["page"], "Settings");
    }
    let mut s = config();
    s["providers"] = json!([]);
    let r = report(&s);
    assert_eq!(r["issues"][0]["code"], "no_provider");
    assert_eq!(r["issues"][0]["page"], "Providers");
    assert_eq!(
        evaluate(&config(), &[], 100, true, vec![])["state"],
        "starting"
    );
    assert_eq!(
        evaluate(&config(), &[], 100, false, vec![])["issues"][0]["code"],
        "no_models"
    );
}

#[test]
fn readiness_explains_direct_exclusion_and_single_pinned_route_cooldown() {
    let mut s = config();
    s["rotate"] = json!(true);
    s["strategy"] = json!("round_robin");
    s["spreadDirect"] = json!(false);
    s["allowDirect"] = json!(false);
    let blocked = report(&s);
    assert_eq!(blocked["state"], "attention");
    assert_eq!(blocked["issues"][0]["code"], "no_route");
    assert_eq!(blocked["issues"][0]["page"], "Routing");
    assert!(
        blocked["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("\"In the spread\"")
    );
    s["spreadDirect"] = json!(true);
    assert_eq!(report(&s)["state"], "ready");
    s["rotate"] = json!(false);
    s["routes"].as_array_mut().unwrap().push(json!({"id":"rest","name":"Resting","kind":"proxy","enabled":true,"url":"socks5://127.0.0.1:1","cooldownUntil":600100}));
    s["providers"][0]["routes"] = json!({"ids":["rest"]});
    let r = report(&s);
    assert_eq!(r["issues"][0]["code"], "no_route", "{r}");
    assert!(
        r["issues"][0]["message"]
            .as_str()
            .unwrap()
            .contains("resting after errors"),
        "{r}"
    );
}

#[tokio::test]
async fn dashboard_spread_switch_changes_only_on_boolean_input() {
    let f = fixture().await;
    for (value, status, expected) in [
        (json!(true), 200, true),
        (json!(false), 200, false),
        (json!("yes"), 400, false),
    ] {
        let reply = f
            .client
            .post(format!("{}/admin/settings", f.base))
            .bearer_auth("synthetic")
            .json(&json!({"spreadDirect":value}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(
            crate::storage::load_settings(&f.state_dir).unwrap()["spreadDirect"],
            expected
        );
    }
}

#[test]
fn legacy_single_strategy_cycles_three_routes_without_direct_by_default() {
    let mut s = config();
    s["strategy"] = json!("single");
    s["rotate"] = json!(true);
    for id in ["a", "b", "c"] {
        s["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id,"kind":"relay","url":"https://example.invalid","enabled":true}));
    }
    let cursor = std::sync::atomic::AtomicUsize::new(0);
    for id in ["a", "b", "c"].into_iter().cycle().take(9) {
        let routes = super::native_route_plan::plan(
            &s,
            &s["providers"][0],
            "openai",
            100,
            &cursor,
            "p/first",
            false,
        )
        .unwrap();
        assert_eq!(routes[0], id);
    }
}

#[tokio::test]
async fn readiness_predicts_auto_refusal_until_the_first_known_model_returns() {
    let f = fixture().await;
    let registry = &f.state.models;
    for id in ["oa", "opencode", "qwenwork"] {
        registry.remove_provider(id);
    }
    let mut s = config();
    s["providers"][0]["id"] = json!("oa");
    let now = 4_102_444_800_000u64;
    for (id, minutes) in [("oa/text", 5), ("oa/later", 25)] {
        let mut row = model(id);
        row.cooldown_until = (now + minutes * 60_000) as f64;
        registry.upsert(row);
    }
    let state = evaluate(&s, &registry.all(), now, false, vec![]);
    assert_eq!(state["state"], "attention");
    let problem = &state["issues"][0];
    assert_eq!(problem["code"], "models_resting");
    assert!(problem["message"].as_str().unwrap().contains("back at 2100-01-01 00:05 UTC"), "{problem}");
    let chat = json!({"model":"auto","messages":[{"role":"user","content":"hi"}]});
    let (status, _) = f.send("/v1/chat/completions", chat.clone()).await;
    assert_eq!(status, 503);
    assert_eq!(f.call_count(), 0);
    registry.upsert(model("oa/text"));
    assert_eq!(evaluate(&s, &registry.all(), now, false, vec![])["state"], "ready");
    assert_eq!(f.send("/v1/chat/completions", chat).await.0, 200);
}
