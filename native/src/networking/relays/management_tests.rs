use super::*;
use crate::{
    gateway::{admin_read::public_settings, native_mcp_http::tests::fixture},
    storage::{load_settings, save_settings},
};

fn old(id: &str, name: &str) -> Value {
    json!({"id":id,"kind":"relay","name":format!("Vercel relay iad1 ({name})"),"url":format!("https://{name}.vercel.app"),"enabled":true,"token":"relay-access"})
}
fn vercel(name: &str) -> (u16, Value) {
    (
        200,
        json!({"readyState":"READY","alias":[format!("{name}.vercel.app")]}),
    )
}

#[tokio::test]
async fn relay_admin_rejects_mismatched_accounts_without_network() {
    let (dir, state, _, mut s) = fixture().await;
    s["routes"] = json!([{"id":"worker","kind":"relay","url":"https://demo.example","token":"relay-access","deployed":{"platform":"cloudflare","name":"demo","account":"a".repeat(32)}}]);
    s["deployTokens"] = json!({"cloudflare":TOKEN});
    s["deployAccounts"] = json!({"cloudflare":"b".repeat(32)});
    save_settings(dir.path(), s).unwrap();
    let m = Mock::verifying(vec![]).await;
    for action in ["update", "remove"] {
        for data in [
            json!({"id":"worker","useSaved":true}),
            json!({"id":"worker","accountId":"c".repeat(32),"token":TOKEN}),
        ] {
            assert_eq!(
                admin(&m, &state, action, data, 409).await["error"],
                "wrong_account"
            );
        }
    }
    assert!(m.take().is_empty());
}

#[tokio::test]
async fn relay_removal_checks_dependencies_legacy_names_and_provider_refusal() {
    let (dir, state, _, mut s) = fixture().await;
    s["routes"] = json!([old("r","remove-me"),old("legacy","polygate-relay-lhr1-abcd"),old("keep","keep-me"),{"kind":"relay","id":"custom","name":"My own","url":"https://custom.vercel.app"}]);
    s["providers"] = json!([{"name":"Dependent","id":"dep","kind":"openai","enabled":true,"routeId":"r","routes":{"ids":["r"]}}]);
    save_settings(dir.path(), s.clone()).unwrap();
    let m = Mock::verifying(vec![
        (200, json!({})),
        (200, json!({})),
        (403, json!({"error":{"message":"not authorized"}})),
    ])
    .await;
    let req = |id: &str| json!({"id":id,"token":TOKEN});
    admin(&m, &state, "remove", req("r"), 409).await;
    s["providers"] = json!([]);
    s["mcp"]["servers"][0]["transport"] = json!("http");
    s["mcp"]["servers"][0]["routeId"] = json!("r");
    save_settings(dir.path(), s.clone()).unwrap();
    admin(&m, &state, "remove", req("r"), 409).await;
    s["mcp"]["servers"] = json!([]);
    s["routeId"] = json!("r");
    save_settings(dir.path(), s.clone()).unwrap();
    admin(&m, &state, "remove", req("r"), 409).await;
    s["routeId"] = json!("direct");
    save_settings(dir.path(), s).unwrap();
    for action in ["remove", "update"] {
        let res = admin(
            &m,
            &state,
            action,
            json!({"id":"custom","token":TOKEN,"platform":"vercel","name":"custom"}),
            400,
        )
        .await;
        assert!(res.to_string().contains("did not deploy"));
    }
    assert!(m.take().is_empty());
    admin(&m, &state, "remove", req("r"), 200).await;
    admin(&m, &state, "remove", req("legacy"), 200).await;
    admin(&m, &state, "remove", req("keep"), 400).await;
    let log = m.take();
    assert_eq!(log.len(), 3);
    assert!(log.iter().all(|c| c.method == Method::DELETE));
    assert_eq!(log[0].uri.path(), "/v9/projects/remove-me");
    assert_eq!(log[1].uri.path(), "/v9/projects/polygate-relay-lhr1-abcd");
    let saved = load_settings(dir.path()).unwrap();
    assert_eq!(saved["routes"].as_array().unwrap().len(), 2);
    assert_eq!(saved["routes"][0]["id"], "keep");
}

#[tokio::test]
async fn vercel_admin_preserves_name_access_region_and_team() {
    let (dir, state, _, mut s) = fixture().await;
    let long = format!("polygate-relay-{}", "a".repeat(45));
    s["routes"] = json!([old("legacy", &long)]);
    save_settings(dir.path(), s).unwrap();
    let m = Mock::verifying(vec![
        vercel(&long),
        (200, json!({})),
        (404, json!({})),
        vercel("team-relay"),
        (200, json!({})),
        vercel("team-relay"),
        (200, json!({})),
        (200, json!({})),
    ])
    .await;
    admin(
        &m,
        &state,
        "update",
        json!({"id":"legacy","token":TOKEN}),
        200,
    )
    .await;
    let id=admin(&m,&state,"deploy",json!({"platform":"vercel","name":"team-relay","teamId":"team_9","region":"iad1","token":TOKEN}),200).await["id"].clone();
    let before = load_settings(dir.path()).unwrap()["routes"][1].clone();
    assert_eq!(before["deployed"]["team"], "team_9");
    admin(&m, &state, "update", json!({"id":id,"token":TOKEN}), 200).await;
    let after = load_settings(dir.path()).unwrap()["routes"][1].clone();
    for field in ["url", "id", "token"] {
        assert_eq!(before[field], after[field]);
    }
    admin(&m, &state, "remove", json!({"id":id,"token":TOKEN}), 200).await;
    let log = m.take();
    assert_eq!(log[0].json()["name"], long);
    for i in [2, 3, 5, 7] {
        assert!(log[i].uri.query().unwrap().contains("teamId=team_9"));
    }
    assert_eq!(log[7].method, Method::DELETE);
    assert_eq!(log[7].uri.path(), "/v9/projects/team-relay");
    assert_eq!(log[5].json()["name"], "team-relay");
    assert_eq!(log[5].json()["regions"], json!(["iad1"]));
    assert_eq!(
        log[5].json()["env"]["POLYGATE_RELAY_TOKEN"],
        before["token"]
    );
}

fn site() -> (u16, Value) {
    (
        200,
        json!({"id":"site-1","account_id":"acct","default_domain":"nl-one.netlify.app"}),
    )
}
fn netlify() -> Vec<(u16, Value)> {
    vec![
        site(),
        (200, json!({})),
        (200, json!([])),
        (200, json!({"id":"nd-1","state":"ready"})),
        (200, json!({})),
        (200, json!({})),
    ]
}
fn worker() -> Vec<(u16, Value)> {
    let mut replies = worker_replies();
    replies.extend(vec![(200, json!({})); 4]);
    replies
}
#[tokio::test]
async fn relay_admin_tokens_stay_scoped_when_saving_and_forgetting() {
    let (dir, state, _, _) = fixture().await;
    let nt = "netlify-fixture-token";
    let ct = "worker-fixture-token";
    let account = "a".repeat(32);
    let m = Mock::verifying([netlify(), worker(), worker(), netlify()].concat()).await;
    admin(
        &m,
        &state,
        "deploy",
        json!({"platform":"netlify","name":"nl-one","token":nt,"remember":true}),
        200,
    )
    .await;
    admin(&m,&state,"deploy",json!({"platform":"cloudflare","name":"cf-one","token":ct,"remember":true,"accountId":account}),200).await;
    let s = load_settings(dir.path()).unwrap();
    assert_eq!(s["deployTokens"], json!({"netlify":nt,"cloudflare":ct}));
    assert_eq!(s["deployAccounts"]["cloudflare"], account);
    assert_eq!(
        s["routes"][0]["deployed"],
        json!({"name":"nl-one","platform":"netlify","siteId":"site-1"})
    );
    let shown = public_settings(&s);
    assert_eq!(
        shown["deployTokens"],
        json!({"netlify":"••••••••","cloudflare":"••••••••"})
    );
    assert!(!shown.to_string().contains(nt) && !shown.to_string().contains(ct));
    admin(
        &m,
        &state,
        "deploy",
        json!({"platform":"cloudflare","name":"cf-two","useSaved":true}),
        200,
    )
    .await;
    admin(
        &m,
        &state,
        "deploy",
        json!({"platform":"netlify","name":"nl-two","useSaved":true}),
        200,
    )
    .await;
    for c in m.take() {
        let path = c.uri.path();
        if path == "/ping" {
            continue;
        }
        let token = if path.starts_with("/client/v4") {
            assert!(path.contains(&account));
            ct
        } else {
            nt
        };
        assert_eq!(c.headers["authorization"], format!("Bearer {token}"));
    }
    admin(
        &m,
        &state,
        "token/forget",
        json!({"platform":"netlify"}),
        200,
    )
    .await;
    assert_eq!(
        load_settings(dir.path()).unwrap()["deployTokens"],
        json!({"cloudflare":ct})
    );
    let err = admin(
        &m,
        &state,
        "deploy",
        json!({"platform":"netlify","useSaved":true}),
        400,
    )
    .await;
    assert!(err.to_string().contains("No Netlify token is saved"));
}

#[tokio::test]
async fn relay_admin_updates_keep_existing_sites_and_workers_on_failure() {
    let (_dir, state, _, _) = fixture().await;
    let n = Mock::verifying(netlify()).await;
    let nl = admin(
        &n,
        &state,
        "deploy",
        json!({"platform":"netlify","name":"nl-one","token":TOKEN}),
        200,
    )
    .await;
    let m = Mock::verifying(vec![
        site(),
        (200, json!({"id":"nd-1","state":"ready"})),
        (200, json!({})),
        (200, json!({})),
        site(),
        (500, json!({"message":"failed"})),
    ])
    .await;
    let req = json!({"id":nl["id"],"token":TOKEN});
    admin(&m, &state, "update", req.clone(), 200).await;
    admin(&m, &state, "update", req, 502).await;
    let log = m.take();
    assert_eq!(log[0].method, Method::GET);
    assert_eq!(log[0].uri.path(), "/api/v1/sites/site-1");
    assert!(!log.iter().any(|c| c.method == Method::DELETE
        || c.uri.path().contains("/env")
        || c.uri.path().ends_with("/sites")));
    let cf = admin(
        &Mock::verifying(worker()).await,
        &state,
        "deploy",
        json!({"platform":"cloudflare","accountId":"a".repeat(32),"name":"demo","token":TOKEN}),
        200,
    )
    .await;
    let m = Mock::verifying(vec![
        (200, json!({"result":{"subdomain":"acme"}})),
        (200, json!({"success":true})),
        (500, json!({"message":"failed"})),
    ])
    .await;
    admin(
        &m,
        &state,
        "update",
        json!({"id":cf["id"],"token":TOKEN}),
        502,
    )
    .await;
    let log = m.take();
    assert_eq!(log.len(), 3);
    assert!(!log.iter().any(|c| c.method == Method::DELETE));
}
