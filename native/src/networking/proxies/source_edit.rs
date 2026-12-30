//! Validate the complete source list before changing either it or the built-in switch.
use serde_json::{Value, json};
use std::collections::HashSet;
use url::Url;

pub(super) fn normalize(input: &Value, saved: Option<&Value>) -> Result<Value, &'static str> {
    let rows = input.as_array().ok_or("Expected a list of proxy sources")?;
    if rows.len() > 200 {
        return Err("At most 200 list links");
    }
    let old = saved
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut links = HashSet::new();
    let mut identities = HashSet::new();
    let mut list = Vec::new();
    for row in rows {
        let raw = row
            .as_str()
            .or_else(|| row["url"].as_str())
            .unwrap_or_default()
            .trim();
        let mut url = Url::parse(raw).map_err(|_| "Invalid proxy list link")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || super::is_private_host(url.host_str().unwrap_or_default())
        {
            return Err("Use a public HTTP or HTTPS proxy list link without embedded credentials");
        }
        url.set_fragment(None);
        if !links.insert(url.clone()) {
            return Err("A proxy list link is listed twice");
        }
        let id = row["id"].as_str().filter(|s| !s.is_empty());
        let prior = old
            .iter()
            .find(|r| id.is_some() && r["id"].as_str() == id)
            .or_else(|| {
                old.iter()
                    .find(|r| r["url"] == raw || r["url"] == url.as_str())
            });
        let key = prior
            .and_then(|r| r["id"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("src-{}", uuid::Uuid::new_v4().simple()));
        if !identities.insert(key.clone()) {
            return Err("Duplicate proxy source ID");
        }
        let proto = row["proto"]
            .as_str()
            .filter(|p| matches!(*p, "http" | "https" | "socks4" | "socks5" | "socks5h"))
            .unwrap_or("all");
        let mut next =
            json!({"id":key,"url":url.as_str(),"enabled":row["enabled"]!=false,"proto":proto});
        if let Some(label) = row["label"]
            .as_str()
            .or_else(|| row["name"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            next["label"] = json!(label.chars().take(60).collect::<String>());
        }
        if let Some(prev) = prior
            && (prev["url"] == raw || prev["url"] == url.as_str())
            && prev["proto"] == proto
        {
            for k in ["lastAt", "lastCount", "lastError"] {
                if let Some(v) = prev.get(k) {
                    next[k] = v.clone();
                }
            }
        }
        list.push(next);
    }
    Ok(Value::Array(list))
}

#[tokio::test]
async fn rejected_source_edits_keep_vault_bytes_and_builtin_selection_unchanged() {
    use crate::gateway::native_protocol_tests::fixture;
    use crate::storage::{load_settings, update_settings};
    let f = fixture().await;
    let saved = json!({"builtin":false,"sources":[{"id":"existing","url":"https://example.com/list.txt","proto":"all","enabled":true,"lastCount":7}]});
    update_settings(&f.state_dir, |s| {
        s["proxyLists"] = saved.clone();
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    let vault = f.state_dir.join("settings.vault");
    let bytes = std::fs::read(&vault).unwrap();
    let post = |sources: Value| {
        f.client
            .post(format!("{}/admin/proxies/sources", f.base))
            .bearer_auth("synthetic")
            .json(&json!({"builtin":true,"sources":sources}))
            .send()
    };
    for invalid in [
        json!([{"url":"not a url"}]),
        json!([{"url":"https://example.com/repeated"},{"url":"https://EXAMPLE.com/repeated#other"}]),
        json!([{"url":"https://example.com/new"},{"url":"http://10.0.0.1/list"}]),
        json!([{"url":"https://user:pass@example.com/list"}]),
        json!([{"id":"existing","url":"https://example.com/a"},{"id":"existing","url":"https://example.com/b"}]),
        json!(
            (0..201)
                .map(|i| json!({"url":format!("https://example.com/{i}")}))
                .collect::<Vec<_>>()
        ),
        json!({}),
    ] {
        assert_eq!(post(invalid).await.unwrap().status(), 400);
        assert_eq!(load_settings(&f.state_dir).unwrap()["proxyLists"], saved);
        assert_eq!(std::fs::read(&vault).unwrap(), bytes);
    }
    let response=post(json!([{"url":"https://example.com/list.txt","lastCount":99},{"url":"https://example.com/new","label":" New ","lastCount":99}])).await.unwrap();
    assert_eq!(response.status(), 200);
    let lists = &load_settings(&f.state_dir).unwrap()["proxyLists"];
    assert_eq!(lists["builtin"], true);
    assert_eq!(lists["sources"][0]["id"], "existing");
    assert_eq!(lists["sources"][0]["lastCount"], 7);
    assert_eq!(lists["sources"][1]["label"], "New");
    assert!(lists["sources"][1].get("lastCount").is_none());
}
