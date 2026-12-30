use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{net::TcpListener, sync::Notify, time::timeout};

fn entry(url: String) -> McpServerEntry {
    McpServerEntry {
        id: "fixture".into(),
        name: "Fixture".into(),
        enabled: true,
        url: Some(url),
        transport: "http".into(),
        ..Default::default()
    }
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

#[tokio::test]
async fn catalogs_follow_cursors_on_one_session_and_reject_duplicate_pages_atomically() {
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let base=serve(Router::new().route("/",post(move|h:HeaderMap,Json(req):Json<Value>|{
 let hits=calls.clone();
 async move{
 let result=if req["method"]=="initialize"{json!({})}else{
 assert_eq!(h["mcp-session-id"],"synthetic");
 let seq=hits.fetch_add(1,Ordering::SeqCst);
 if seq.is_multiple_of(2){assert!(req["params"]["cursor"].is_null());}else{assert_eq!(req["params"]["cursor"],"abc");}
 json!({"tools":[{"name":format!("tool_{seq}")}],"nextCursor":if seq==1{Value::Null}else{json!("abc")}})
 };
 ([("mcp-session-id","synthetic")],Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})))
 }
 }))).await;
    let hub = McpHub::default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    hub.upsert_server(entry(base));
    assert_eq!(reconnect_server(&client, &hub, "fixture").await, Ok(2));
    assert!(
        reconnect_server(&client, &hub, "fixture")
            .await
            .unwrap_err()
            .contains("repeated")
    );
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    assert_eq!(
        hub.visible_tools()
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["tool_0", "tool_1"]
    );
}

#[tokio::test]
async fn blocked_mcp_catalog_is_cancelled_by_new_refresh_address_change_or_disable() {
    for action in ["refresh", "replace", "disable", "remove"] {
        let started = Arc::new(Notify::new());
        let ready = started.clone();
        let visits = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/{name}",
            post(
                move |axum::extract::Path(path): axum::extract::Path<String>,
                      Json(req): Json<Value>| {
                    let ready = ready.clone();
                    let visits = visits.clone();
                    async move {
                        let result = match req["method"].as_str() {
                            Some("tools/list") => {
                                if visits.fetch_add(1, Ordering::SeqCst) == 0 {
                                    ready.notify_one();
                                    std::future::pending::<()>().await;
                                }
                                json!({"tools":[{"name":path}]})
                            }
                            Some("tools/call") => json!({"content":[{"type":"text","text":path}]}),
                            _ => json!({}),
                        };
                        Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                    }
                },
            ),
        );
        let base = serve(app).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let hub = McpHub::default();
        let first = entry(format!("{base}/old"));
        let new = entry(format!("{base}/new"));
        hub.upsert_server(first.clone());
        let old = tokio::spawn({
            let hub = hub.clone();
            let client = client.clone();
            async move { reconnect_server(&client, &hub, "fixture").await }
        });
        timeout(Duration::from_secs(3), started.notified())
            .await
            .unwrap();
        match action {
            "refresh" => assert_eq!(reconnect_server(&client, &hub, "fixture").await, Ok(1)),
            "replace" => hub.upsert_server(new.clone()),
            "disable" => hub.upsert_server(McpServerEntry {
                enabled: false,
                ..first.clone()
            }),
            _ => {
                assert!(hub.remove_server("fixture"));
            }
        }
        assert!(
            timeout(Duration::from_secs(2), old)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .contains("superseded")
        );
        if action == "refresh" {
            assert_eq!(hub.visible_tools()[0].name, "old");
        } else {
            assert!(hub.visible_tools().is_empty());
        }
        hub.upsert_server(new.clone());
        assert_eq!(reconnect_server(&client, &hub, "fixture").await, Ok(1));
        assert_eq!(hub.visible_tools()[0].name, "new");
        let current = hub.server_entry("fixture").unwrap();
        let result = call_entry_tool(&client, &current, "new", json!({}))
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "new");
    }
}

#[tokio::test]
async fn dashboard_reconnect_recovers_missing_enabled_http_server_and_never_overrides_disable() {
    let f = crate::gateway::native_protocol_tests::fixture().await;
    let base = serve(Router::new().route(
        "/",
        post(|Json(req): Json<Value>| async move {
            let result = match req["method"].as_str() {
                Some("tools/list") => json!({"tools":[{"name":"where"}]}),
                Some("tools/call") => json!({"content":[{"type":"text","text":"restored"}]}),
                _ => json!({}),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }),
    ))
    .await;
    let server = entry(base);
    let save = |enabled: bool| {
        let mut saved = server.clone();
        saved.enabled = enabled;
        crate::storage::update_settings(&f.state_dir, |s| {
            s["mcp"] = json!({"enabled":true,"servers":[saved]});
            Ok::<_, ()>(())
        })
        .unwrap()
        .unwrap();
    };
    let reconnect = || {
        f.client
            .post(format!("{}/admin/mcp/servers/reconnect", f.base))
            .bearer_auth("synthetic")
            .json(&json!({"id":"fixture"}))
            .send()
    };
    save(false);
    assert_eq!(reconnect().await.unwrap().status(), 400);
    assert!(f.state.mcp.server_entry("fixture").is_none());
    save(true);
    let result = reconnect()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["status"]["state"], "ready", "{result}");
    let recovered = f.state.mcp.server_entry("fixture").unwrap();
    let answer = call_entry_tool(&f.client, &recovered, "where", json!({}))
        .await
        .unwrap();
    assert_eq!(answer["content"][0]["text"], "restored");
    f.state.mcp.upsert_server(McpServerEntry {
        enabled: false,
        ..recovered
    });
    assert_eq!(reconnect().await.unwrap().status(), 400);
    assert!(!f.state.mcp.server_entry("fixture").unwrap().enabled);
}

#[tokio::test]
async fn closing_at_final_catalog_reply_prevents_publication() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let base = serve(Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(req["method"], ["initialize", "tools/list"][n]);
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":{"tools":[]}}))
            }
        }),
    ))
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let result = checked_rpc(
        &client,
        &base,
        &BTreeMap::new(),
        5,
        "tools/list",
        json!({}),
        || {
            if calls.load(Ordering::SeqCst) == 2 {
                Err("Disconnected".into())
            } else {
                Ok(())
            }
        },
    )
    .await;
    assert_eq!(result.unwrap_err(), "Disconnected");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
