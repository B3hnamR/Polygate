use super::super::{native_exit_resolver, native_pool_funnel, native_vpn_common::ExitScope};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[tokio::test]
async fn pool_rotates_deep_ready_peers_and_records_a_model_refusal() {
    let f = fixture().await;
    let pool = &f.state.proxies;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let refused = Arc::new(AtomicBool::new(false));
    let mut urls = Vec::new();
    for index in 0..2 {
        let calls = seen.clone();
        let blocked = refused.clone();
        let url=serve(Router::new().fallback(move |uri:axum::http::Uri| async move {
            assert_eq!(uri.path(),"/v1/chat/completions");
            calls.lock().unwrap().push(index);
            if index==0 && blocked.load(Ordering::SeqCst) {
                return (StatusCode::FORBIDDEN,"denied by mock").into_response();
            }
            sse(&[json!({"id":"chatcmpl-pool","choices":[{"index":0,"delta":{"content":"Verified proxy"}}]}),
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})])
        })).await;
        pool.add(index.to_string(), url.clone()).unwrap();
        urls.push(url);
    }
    native_pool_funnel::attach_pool_route(&f.state_dir, None, 2, true).unwrap();
    let settings = crate::storage::update_settings(&f.state_dir, |s| {
        s["pool"]["deepTest"] = json!(true);
        s["strategy"] = json!("round_robin");
        s["allowDirect"] = json!(false);
        s["providers"][2]["routeId"] = json!("proxy-pool");
        Ok::<_, ()>(s.clone())
    })
    .unwrap()
    .unwrap();
    let pick = |scope| {
        native_exit_resolver::resolve_proxy_pool_exit(
            &settings,
            pool,
            100,
            &Default::default(),
            "opencode",
            scope,
        )
    };
    let chat = json!({"model":"opencode/tool","messages":[{"role":"user","content":"Test route"}]});
    let path = "/v1/chat/completions";
    for url in &urls {
        pool.set_health(url, "ready", 1, false, "", 0, 0, 100);
    }
    assert!(pick(ExitScope::OpenCode).is_err());
    for (i, url) in urls.iter().enumerate() {
        let probe = json!({"exit":{"kind":"proxy","url":url},"url":"http://example.invalid/v1/chat/completions","token":"synthetic","chat":chat});
        let mut headers = HeaderMap::new();
        headers.insert("x-pg-input", "fixture".parse().unwrap());
        let reply = super::super::compatible::handle(
            &f.client,
            "fixture",
            &headers,
            axum::body::Body::from(probe.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(reply.status(), 200);
        let body = axum::body::to_bytes(reply.into_body(), 8192).await.unwrap();
        assert!(
            std::str::from_utf8(&body)
                .unwrap()
                .contains("Verified proxy")
        );
        pool.set_health(url, "ready", 10 + i as u64, true, "", 0, 0, 100);
    }
    assert_eq!(*seen.lock().unwrap(), [0, 1]);
    seen.lock().unwrap().clear();
    for n in 0..4 {
        if n == 2 {
            refused.store(true, Ordering::SeqCst);
        }
        let reply = f.json(path, chat.clone()).await;
        assert_eq!(reply["choices"][0]["message"]["content"], "Verified proxy");
    }
    assert_eq!(*seen.lock().unwrap(), [0, 1, 0, 1, 1]);
    assert_eq!(
        pool.list()
            .iter()
            .find(|e| e.url == urls[0])
            .unwrap()
            .status,
        "blocked"
    );
    assert_eq!(pick(ExitScope::OpenCode).unwrap().0, urls[1]);
    assert_eq!(f.call_count(), 0);
}

#[tokio::test]
async fn pool_standby_restores_the_original_route_after_reselection() {
    let f = fixture().await;
    for active in [true, true, false] {
        native_pool_funnel::attach_pool_route(&f.state_dir, None, 2, active).unwrap();
        let settings = crate::storage::load_settings(&f.state_dir).unwrap();
        assert_eq!(
            settings["routeId"],
            if active { "proxy-pool" } else { "direct" }
        );
        if active {
            assert_eq!(settings["previousRouteId"], "direct");
        }
        assert_eq!(
            settings["routes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["id"] == "proxy-pool")
                .count(),
            1
        );
    }
}

#[test]
fn model_probe_health_does_not_leak_between_providers() {
    use super::super::proxy_pool::ProxyPool;
    let pool = ProxyPool::default();
    let mut settings = json!({"pool":{"deepTest":true},"strategy":"round_robin"});
    let urls = ["http://127.0.0.1:8001", "http://127.0.0.1:8002"];
    let pick = |s: &Value, provider: &str, scope| {
        native_exit_resolver::resolve_proxy_pool_exit(
            s,
            &pool,
            100,
            &Default::default(),
            provider,
            scope,
        )
        .unwrap()
        .0
    };
    for (i, u) in urls.iter().enumerate() {
        pool.add(i.to_string(), *u).unwrap();
        pool.set_health(u, "ready", 10 + i as u64, true, "", 0, 0, 100);
    }
    for id in ["first", "second"] {
        assert_eq!(pick(&settings, id, ExitScope::Other), urls[0]);
    }
    assert_eq!(pick(&settings, "first", ExitScope::Other), urls[1]);
    pool.record_model_refusal(urls[0], 100);
    settings["strategy"] = json!("fastest");
    assert_eq!(pick(&settings, "first", ExitScope::Other), urls[0]);
    assert_eq!(pick(&settings, "opencode", ExitScope::OpenCode), urls[1]);
    pool.set_health(urls[0], "ready", 5, true, "", 0, 0, 100);
    assert_eq!(pick(&settings, "opencode", ExitScope::OpenCode), urls[0]);
    settings["pool"]["mode"] = json!("selected");
    settings["routes"] = json!([{"id":"proxy-pool","poolUrls":[urls[1]]}]);
    assert_eq!(pick(&settings, "opencode", ExitScope::OpenCode), urls[1]);
}

#[tokio::test]
async fn pool_settings_and_proxy_actions_reject_invalid_edits_atomically() {
    let f = fixture().await;
    let post = |path: &str, body: Value| {
        f.client
            .post(format!("{}/admin/{path}", f.base))
            .bearer_auth("synthetic")
            .json(&body)
            .send()
    };
    let patch = json!({"standby":true,"standbyTarget":3,"apiMaxLatencyMs":1500});
    assert_eq!(post("pool/settings", patch).await.unwrap().status(), 200);
    let load = || crate::storage::load_settings(&f.state_dir).unwrap()["pool"].clone();
    let before = load();
    assert_eq!(before["standbyTarget"], 3);
    assert_eq!(before["apiMaxLatencyMs"], 1500);
    for invalid in [
        json!({"standby":false,"standbyTarget":0}),
        json!({"keepWarm":"yes"}),
        json!({"mode":"unknown"}),
        json!({"concurrency":33}),
        json!({"retries":9}),
        json!({"recheckMinutes":4}),
        json!({"apiTimeoutSec":"NaN"}),
        json!([]),
    ] {
        assert_eq!(post("pool/settings", invalid).await.unwrap().status(), 400);
        assert_eq!(load(), before);
    }
    assert_eq!(
        post("proxies/import", json!({"text":"   "}))
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        post("proxies/remove", json!({})).await.unwrap().status(),
        400
    );
    for urls in [json!([]), json!(["", "  "]), json!([false, null])] {
        let reply = post("proxies/remove", json!({"urls":urls})).await.unwrap();
        assert_eq!(reply.status(), 400);
    }
    for body in [
        json!({"urls":["http://203.0.113.1:80"]}),
        json!({"all":true}),
    ] {
        assert_eq!(post("proxies/remove", body).await.unwrap().status(), 200);
    }
    assert_eq!(post("proxies/stop", json!({})).await.unwrap().status(), 200);
}

#[tokio::test]
async fn dashboard_pool_pages_and_filters_keep_global_stage_counts() {
    let f = fixture().await;
    let pool = &f.state.proxies;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    for i in 0..120 {
        let scheme = if i % 4 == 0 { "socks5" } else { "http" };
        let url = format!("{scheme}://192.0.2.{i}:8080");
        pool.add(i.to_string(), &url).unwrap();
        match i {
            0..=9 => {
                pool.set_health(&url, "ready", 80 + i, true, "", 0, 0, now);
                pool.set_api_result(&url, true, 200 + i, now);
            }
            10..=29 => pool.set_api_result(&url, true, 300 + i, now),
            30..=34 => pool.mark_exhausted_exit(&url, now + 3_600_000, now),
            35..=44 => pool.set_health(&url, "unreachable", 0, false, "", now + 60_000, 0, now),
            45 => pool.set_api_result(&url, true, 9000, now),
            _ => {}
        }
    }
    let get = |query: &str| {
        let request = f
            .client
            .get(format!("{}/admin/pool?{query}", f.base))
            .bearer_auth("synthetic");
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let counts = json!({"all":120,"ready":10,"api":20,"exhausted":5,"failed":11,"untested":74});
    let all = get("").await;
    assert_eq!(all["counts"], counts);
    assert_eq!(all["total"], 120);
    assert_eq!(all["page"], 1);
    assert_eq!(all["pages"], 3);
    assert_eq!(all["entries"].as_array().unwrap().len(), 50);
    assert_eq!(all["entries"][0]["stage"], "ready");
    assert_eq!(get("page=3").await["entries"].as_array().unwrap().len(), 20);
    assert_eq!(get("page=99").await["page"], 3);
    assert_eq!(get("page=0").await["page"], 1);
    assert_eq!(get("pageSize=5").await["pageSize"], 10);
    for stage in ["ready", "exhausted", "failed", "api", "untested"] {
        let tab = get(&format!("tab={stage}")).await;
        assert_eq!(tab["counts"], counts);
        assert_eq!(tab["total"], counts[stage]);
        assert!(
            tab["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["stage"] == stage)
        );
    }
    assert_eq!(get("proto=socks5").await["total"], 30);
    assert_eq!(
        get("q=192.0.2.7%3A").await["entries"][0]["host"],
        "192.0.2.7"
    );
    assert_eq!(
        get("q=192.0.2.45%3A").await["entries"][0]["stage"],
        "failed"
    );
    assert_eq!(get("tab=api").await["entries"][0]["host"], "192.0.2.10");
    let sorted = get("tab=api&sort=api").await;
    let ms = sorted["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["health"]["api"]["latency"].as_u64().unwrap());
    assert!(ms.eq(310..330));
}
