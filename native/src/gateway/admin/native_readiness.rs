use super::{
    model_registry::{ModelRecord, ModelState},
    native_keys::{ClientKey, whole},
};
use serde_json::{Value, json};

fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn inbox(s: &Value) -> Vec<&'static str> {
    ["zai", "qwenwork"]
        .into_iter()
        .filter(|&kind| {
            let mail = &s[kind]["mail"];
            mail["inboxUrl"].as_str().is_some_and(|v| !v.is_empty())
                && mail["inboxOk"] != true
                && (kind == "zai"
                    || matches!(
                        s[kind]["mailProvider"].as_str(),
                        None | Some("" | "cloudflare")
                    ))
        })
        .collect()
}

fn label(ms: u64) -> String {
    let (date, h, m) = super::native_zai_maint::local_date_parts(ms, 0.0);
    format!("{date} {h:02}:{m:02} UTC")
}

pub fn evaluate(
    s: &Value,
    models: &[ModelRecord],
    now: u64,
    warming: bool,
    catalog: Vec<Value>,
) -> Value {
    evaluate_at(s, models, now, warming, catalog, &super::native_route_plan::SPREAD_CURSOR)
}

pub(super) fn evaluate_at(
    s: &Value,
    models: &[ModelRecord],
    now: u64,
    warming: bool,
    catalog: Vec<Value>,
    cursor: &std::sync::atomic::AtomicUsize,
) -> Value {
    let providers: Vec<_> = rows(&s["providers"])
        .iter()
        .filter(|p| p["enabled"] == true)
        .collect();
    let known: Vec<_> = models
        .iter()
        .filter(|m| m.state != ModelState::Unavailable && providers.iter().any(|p| p["id"] == m.provider_id))
        .collect();
    let usable: Vec<_> = known
        .iter()
        .filter(|m| m.cooldown_until <= now as f64)
        .collect();
    let keys: Vec<_> = rows(&s["keys"])
        .iter()
        .collect();
    let mut good = Vec::new();
    let mut problems = Vec::new();
    for k in &keys {
        if k["enabled"] == false { continue; }
        let reason = if k["value"].as_str().is_none_or(str::is_empty) {
            "is disabled"
        } else if (1..=now).contains(&whole(&k["expiresAt"])) {
            "has expired"
        } else if whole(&k["budget"]) > 0 && whole(&k["used"]) >= whole(&k["budget"]) {
            "has used up its token budget"
        } else {
            good.push(ClientKey::read(k));
            continue;
        };
        problems.push(json!({"id":k["id"].as_str().unwrap_or_default(),"name":k["name"].as_str().unwrap_or("Key"),"reason":reason}));
    }
    let mut allowed = false;
    let mut routed = false;
    let mut reason = String::new();
    let mut missing = Vec::new();
    for p in &providers {
        if rows(&p["routes"]["ids"])
            .iter()
            .any(|id| !rows(&s["routes"]).iter().any(|r| r["id"] == *id))
        {
            missing.push(json!({"provider_id":p["id"],"provider_name":p["name"].as_str().unwrap_or("Provider")}));
        }
        for m in usable.iter().filter(|m| {
            p["id"] == m.provider_id && (good.is_empty() || good.iter().any(|k| k.may_use(&m.id, &m.upstream_id)))
        }) {
            if routed {
                break;
            }
            allowed = true;
            if rows(&s["routes"]).is_empty() {
                reason = "No route is configured.".into();
                break;
            }
            match super::native_route_plan::plan(
                s,
                p,
                p["kind"].as_str().unwrap_or_default(),
                now,
                cursor,
                &m.id,
                true,
            ) {
                Ok(ids) => routed |= !ids.is_empty(),
                Err(e) if e.starts_with("No eligible route in the rotation") => reason = format!("All configured routes are unavailable. {e}"),
                Err(e) => reason = e,
            }
        }
    }
    let until = |v: &Value| Some(whole(v)).filter(|&n| n > now).map(label);
    let uses_warp = s["warp"]["engine"] != "disabled"
        && (s["routeId"] == "warp" || s["rotate"] == true || providers.iter().any(|p|
            p["routeId"] == "warp" || rows(&p["routes"]["ids"]).iter().any(|id| id == "warp")));
    let routes:Vec<_>=rows(&s["routes"]).iter().filter(|r|r["enabled"]!=false).map(|r|json!({
 "id":r["id"].as_str().unwrap_or_default(),"name":r["name"].as_str().unwrap_or("Route"),"warp_down":r["kind"]=="warp" && uses_warp && !r["connected"].as_bool().unwrap_or_else(super::native_warp::is_running),
 "rest_until_label":until(&r["cooldownUntil"]),"reset_until_label":until(&r["exhaustedUntil"])
 })).collect();
    let starting = warming && known.is_empty();
    let input = json!({"op":"evaluate","provider_count":providers.len(),"known_count":known.len(),"usable_count":usable.len(),"starting":starting,
 "first_back_label":label(known.iter().map(|m|m.cooldown_until as u64).min().unwrap_or(now)),
 "usable_key_count":good.len(),"key_count":keys.len(),"all_key_reasons":problems.iter().filter_map(|p|p["reason"].as_str()).collect::<Vec<_>>().join(", "),
 "key_issues":problems,"any_allowed_model":allowed,"any_routed":routed,"route_reason":reason,"missing_routes":missing,"catalog_issues":catalog,"route_issues":routes,
 });
    let all=super::checklist_policy::convert(input.to_string().as_bytes()).and_then(|b|serde_json::from_slice::<Value>(&b).ok()).unwrap_or_else(||json!({"items":[{"severity":"blocking","id":"invalid","page":"Settings","detail":"Check gateway settings","title":"Invalid configuration"}]}));
    let items = rows(&all["items"]);
    let visible: Vec<_> = items
        .iter()
        .filter(|i| {
            i["severity"] != "warning"
                || s["checklistAck"][i["id"].as_str().unwrap_or_default()] != i["detail"]
        })
        .collect();
    let issues: Vec<_> = visible
        .iter()
        .filter(|i| s["enabled"] != false || i["id"] == "no_provider")
        .filter(|i| i["severity"] == "blocking")
        .map(|i| json!({"code":i["id"],"message":i["detail"],"page":i["page"]}))
        .collect();
    let state = if s["enabled"] == false { "paused" } else if !issues.is_empty() { "attention" } else if starting { "starting" } else { "ready" };
    json!({"state":state,"ready":state=="ready","issues":issues,"checklist":visible,"acknowledged":items.len()-visible.len(),"starting":starting})
}
#[test]
fn readiness_warns_for_expired_keys_and_cloudflare() {
    let mut s = json!({"zai":{"mail":{"inboxUrl":"local"}},"keys":[{"id":"k","name":"expired","value":"key","expiresAt":1},{"id":"ok","value":"ready"}]});
    assert_eq!(inbox(&s), vec!["zai"]);
    let r = evaluate(&s, &[], 20, false, vec![]);
    assert_eq!(r["issues"][0]["code"], "no_provider");
    let warning = rows(&r["checklist"])
        .iter()
        .find(|i| i["id"] == "key:k")
        .unwrap();
    s["checklistAck"] = json!({"key:k":warning["detail"]});
    assert_eq!(evaluate(&s, &[], 20, false, vec![])["acknowledged"], 1);
}

#[test]
fn scoped_catalog_recovery_clears_only_the_refreshed_provider() {
    let r = super::model_registry::ModelRegistry::default();
    let s = json!({"providers":[{"id":"a","enabled":true},{"id":"b","enabled":true}]});
    let targets = rows(&s["providers"]);
    r.record_catalog(targets, &["a: HTTP 503".into(), "b: Bearer abc".into()]);
    assert_eq!(r.catalog_issues(&s).len(), 2);
    r.record_catalog(&targets[..1], &[]);
    let issues = r.catalog_issues(&s);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["error"], "[redacted]");
    let report = evaluate(&s, &[], 20, false, issues);
    assert!(
        rows(&report["checklist"])
            .iter()
            .any(|i| i["id"] == "catalog:b")
    );
}
