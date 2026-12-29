use super::*;
use axum::http::HeaderMap;

#[tokio::test]
async fn access_smoke_counts_only_accepted_model_calls() {
    let f = fixture().await;
    set(&f, json!({"enabled":false,"used":20,"rpm":1}));
    let check = |secret: &str, count| {
        let mut h = HeaderMap::new();
        h.insert("x-api-key", secret.parse().unwrap());
        f.keys.authorize(&f.state_dir, &h, count)
    };
    for (s, c) in [("", false), ("unknown", true)] {
        assert_eq!(check(s, c).err().unwrap().status, 401);
    }
    assert_eq!(check(SECRET, true).err().unwrap().kind, "permission_error");
    set(&f, json!({"enabled":true,"expiresAt":1}));
    assert_eq!(check(SECRET, true).err().unwrap().kind, "key_expired");
    set(&f, json!({"expiresAt":null,"budget":20}));
    assert_eq!(
        check(SECRET, true).err().unwrap().kind,
        "insufficient_quota"
    );
    let id = saved(&f)["id"].as_str().unwrap().to_owned();
    f.keys.reset(&f.state_dir, &id);
    assert_eq!(check(SECRET, false).unwrap().id, id);
    assert_eq!(check(SECRET, true).unwrap().id, id);
    assert_eq!(check(SECRET, true).err().unwrap().kind, "rate_limit_error");
    assert_eq!(check(SECRET, false).unwrap().id, id);
    assert_eq!(saved(&f)["requests"], 1);
}

#[tokio::test]
async fn token_smoke_reconciles_budget_rate_cancel_and_invalid_usage() {
    let f = fixture().await;
    set(
        &f,
        json!({"used":10,"budget":110,"tpm":100,"models":["two/a"]}),
    );
    crate::storage::update_settings(&f.state_dir, |s| {
        s["keys"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"other","value":"second","enabled":true,"tpm":100,"budget":500}));
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let key = |s: &str| {
        let mut h = HeaderMap::new();
        h.insert("x-api-key", s.parse().unwrap());
        f.keys.authorize(&f.state_dir, &h, false).unwrap()
    };
    let reserve = |k: &ClientKey, n: u64| {
        let names = ("one/a", "a");
        let body = json!({"max_tokens":n,"messages":[]});
        let bound = super::super::native_allowance::bound("openai", names, 0, &body, 0).unwrap();
        f.keys.reserve(&f.state_dir, k, names, 0, Some(bound))
    };
    assert_eq!(
        reserve(&key(SECRET), 70).err().unwrap().kind,
        "permission_error"
    );
    set(&f, json!({"models":["one/a"]}));
    let first = reserve(&key(SECRET), 70).unwrap();
    assert_eq!(
        reserve(&key(SECRET), 31).err().unwrap().kind,
        "insufficient_quota"
    );
    first.settle(20);
    assert_eq!(saved(&f)["used"], 30);
    assert_eq!(
        reserve(&key(SECRET), 81).err().unwrap().kind,
        "insufficient_quota"
    );
    set(&f, json!({"budget":500}));
    let primary = key(SECRET);
    assert_eq!(
        reserve(&primary, 81).err().unwrap().kind,
        "rate_limit_error"
    );
    let last = reserve(&primary, 80).unwrap();
    assert_eq!(
        f.keys.check_rate(&primary).unwrap_err().kind,
        "rate_limit_error"
    );
    last.settle(u64::MAX);
    assert_eq!(saved(&f)["used"], 110);
    let other = key("second");
    f.keys.check_rate(&other).unwrap();
    let pending = reserve(&other, 100).unwrap();
    assert!(f.keys.check_rate(&other).is_err());
    drop(pending);
    f.keys.check_rate(&other).unwrap();
    reserve(&other, 100).unwrap().settle(0);
    assert_eq!(saved(&f)["used"], 110);
}
