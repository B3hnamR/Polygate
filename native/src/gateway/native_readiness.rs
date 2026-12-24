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

pub fn evaluate(s: &Value, models: &[ModelRecord], now: u64, warming: bool) -> Value {
    let providers: Vec<_> = rows(&s["providers"])
        .iter()
        .filter(|p| p["enabled"] == true)
        .collect();
    let known: Vec<_> = models
        .iter()
        .filter(|m| m.state != ModelState::Unavailable)
        .collect();
    let usable: Vec<_> = known
        .iter()
        .filter(|m| m.cooldown_until <= now as f64)
        .collect();
    let keys: Vec<_> = rows(&s["keys"])
        .iter()
        .filter(|k| k["agent"] != true)
        .collect();
    let mut good = Vec::new();
    let mut problems = Vec::new();
    for k in &keys {
        let reason = if k["enabled"] == false || k["value"].as_str().is_none_or(str::is_empty) {
            "is disabled"
        } else if (1..=now).contains(&whole(&k["expiresAt"])) {
            "has expired"
        } else if whole(&k["budget"]) > 0 && whole(&k["used"]) >= whole(&k["budget"]) {
            "has used its budget"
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
            p["id"] == m.provider_id && good.iter().any(|k| k.may_use(&m.id, &m.upstream_id))
        }) {
            if routed {
                break;
            }
            allowed = true;
            match super::native_route_plan::plan(
                s,
                p,
                p["kind"].as_str().unwrap_or_default(),
                now,
                &super::native_route_plan::SPREAD_CURSOR,
                &m.id,
                true,
            ) {
                Ok(ids) => routed |= !ids.is_empty(),
                Err(e) => reason = e,
            }
        }
    }
    let until = |v: &Value| Some(whole(v)).filter(|&n| n > now).map(label);
    let routes:Vec<_>=rows(&s["routes"]).iter().filter(|r|r["enabled"]!=false).map(|r|json!({
 "id":r["id"].as_str().unwrap_or_default(),"name":r["name"].as_str().unwrap_or("Route"),"warp_down":r["kind"]=="warp"&&r["connected"]==false,
 "rest_until_label":until(&r["cooldownUntil"]),"reset_until_label":until(&r["exhaustedUntil"])
 })).collect();
    let starting = warming && known.is_empty();
    let input = json!({"op":"evaluate","provider_count":providers.len(),"known_count":known.len(),"usable_count":usable.len(),"starting":starting,
 "first_back_label":label(known.iter().map(|m|m.cooldown_until as u64).min().unwrap_or(now)),
 "usable_key_count":good.len(),"key_count":keys.len(),"all_key_reasons":problems.iter().filter_map(|p|p["reason"].as_str()).collect::<Vec<_>>().join(", "),
 "key_issues":problems,"any_allowed_model":allowed,"any_routed":routed,"route_reason":reason,"missing_routes":missing,"catalog_issues":[],"route_issues":routes,
 "agent_recovery":{"desktop":true,"engine_state":if s["agent"]["engineStopped"]==true{"stopped"}else{"running"},"engine_installed":true,"engine_message":"","agent_key_problem":"","paused_sessions":[]}});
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
        .filter(|i| i["severity"] == "blocking")
        .map(|i| json!({"code":i["id"],"message":i["detail"],"page":i["page"]}))
        .collect();
    json!({"issues":issues,"checklist":visible,"acknowledged":items.len()-visible.len(),"starting":starting})
}
#[test]
fn readiness_warns_for_expired_keys_and_cloudflare() {
    let mut s = json!({"zai":{"mail":{"inboxUrl":"local"}},"keys":[{"id":"k","name":"expired","value":"key","expiresAt":1},{"id":"ok","value":"ready"}]});
    assert_eq!(inbox(&s), vec!["zai"]);
    let r = evaluate(&s, &[], 20, false);
    assert_eq!(r["issues"][0]["code"], "no_provider");
    let warning = rows(&r["checklist"])
        .iter()
        .find(|i| i["id"] == "key:k")
        .unwrap();
    s["checklistAck"] = json!({"key:k":warning["detail"]});
    assert_eq!(evaluate(&s, &[], 20, false)["acknowledged"], 1);
}
