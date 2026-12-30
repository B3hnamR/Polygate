use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    sync::{Notify, mpsc},
    time::timeout,
};

#[tokio::test]
async fn closing_during_mcp_initialization_listing_or_call_retires_only_that_session() {
    for phase in ["initialize", "tools/list", "tools/call"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/rpc", listener.local_addr().unwrap());
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let count = Arc::new(AtomicUsize::new(0));
        let (sent, mut closed) = mpsc::unbounded_channel();
        let rpc=post({
            let arrived=arrived.clone(); let release=release.clone(); let count=count.clone();
            move|headers:HeaderMap,Json(req):Json<Value>|{
                let arrived=arrived.clone(); let release=release.clone(); let count=count.clone();
                async move{
                    let method=req["method"].as_str().unwrap();
                    if method=="initialize"{count.fetch_add(1,Ordering::SeqCst);}
                    let n=count.load(Ordering::SeqCst);
                    let id=format!("session-{n}");
                    if method!="initialize"{assert_eq!(headers["mcp-session-id"],id);}
                    if method==phase && n==1{
                        arrived.notify_one(); release.notified().await;
                    }
                    ([("mcp-session-id",id)],Json(json!({"jsonrpc":"2.0","id":req["id"],"result":{"tools":[{"name":"where"}]}})))
                }
            }
        }).delete(move|headers:HeaderMap|async move{
            assert_eq!(headers["authorization"],"Bearer synthetic");
            sent.send(headers["mcp-session-id"].to_str().unwrap().to_string()).unwrap();
            axum::http::StatusCode::NO_CONTENT
        });
        let app = Router::new().route("/rpc", rpc);
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let hub = McpHub::default();
        let mut entry = McpServerEntry {
            id: "demo".into(),
            url: Some(url.clone()),
            enabled: true,
            transport: "http".into(),
            headers: BTreeMap::from([("authorization".into(), "Bearer synthetic".into())]),
            ..Default::default()
        };
        hub.upsert_server(entry.clone());
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let running = tokio::spawn({
            let entry = entry.clone();
            let hub = hub.clone();
            let client = client.clone();
            async move {
                if phase == "tools/call" {
                    let mut ticket = hub.watch_call(&entry).unwrap();
                    tokio::select! {
                        _=ticket.changed()=>Err("changed".to_owned()),
                        out=call_http_entry_tool(&client,&entry,"where",json!({}))=>out.map(|_|1)
                    }
                } else {
                    reconnect_server(&client, &hub, "demo").await
                }
            }
        });
        timeout(Duration::from_secs(3), arrived.notified())
            .await
            .unwrap();
        entry.enabled = false;
        hub.upsert_server(entry.clone());
        assert!(
            timeout(Duration::from_secs(1), running)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        release.notify_one();
        assert_eq!(
            timeout(Duration::from_secs(3), closed.recv())
                .await
                .unwrap()
                .as_deref(),
            Some("session-1")
        );
        assert!(hub.visible_tools().is_empty());
        entry.enabled = true;
        hub.upsert_server(entry.clone());
        assert_eq!(reconnect_server(&client, &hub, "demo").await, Ok(1));
        assert_eq!(
            timeout(Duration::from_secs(3), closed.recv())
                .await
                .unwrap()
                .as_deref(),
            Some("session-2")
        );
        assert_eq!(count.load(Ordering::SeqCst), 2);
        task.abort();
    }
}
