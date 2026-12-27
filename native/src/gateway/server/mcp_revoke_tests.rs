use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn mutations(saved: &Value) -> Vec<Value> {
    let mut cases = Vec::new();
    for (pointer, value) in [
        ("/keys", json!([])),
        ("/keys/0/id", json!("different")),
        ("/keys/0/value", json!("rotated")),
        ("/keys/0/enabled", json!(false)),
        ("/mcp/enabled", json!(false)),
        ("/mcp/servers", json!([])),
        ("/mcp/servers/0/enabled", json!(false)),
        ("/mcp/servers/0/keys", json!(["elsewhere"])),
        ("/mcp/servers/0/disabledTools", json!(["read"])),
        ("/mcp/servers/0/headers", json!({"x-fixture":"changed"})),
        ("/mcp/servers/0/url", json!("http://127.0.0.1:1")),
        ("/mcp/servers/0/routeId", json!("other")),
    ] {
        let mut next = saved.clone();
        *next.pointer_mut(pointer).unwrap() = value;
        cases.push(next);
    }
    let mut expired = saved.clone();
    expired["keys"][0]["expiresAt"] = json!(1);
    cases.push(expired);
    let mut exhausted = saved.clone();
    exhausted["keys"][0]["budget"] = json!(1);
    cases.push(exhausted);
    cases
}

#[tokio::test]
async fn stale_servers_are_hidden_and_calls_stop_during_initialization_or_between_batch_items() {
    for phase in ["body", "initialize", "tools/call"] {
        let (dir, state, _, mut saved) = tests::fixture().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = &mut saved["mcp"]["servers"][0];
        server["command"] = Value::Null;
        server["url"] = json!(format!("http://{}/rpc", listener.local_addr().unwrap()));
        state
            .mcp
            .upsert_server(serde_json::from_value(server.clone()).unwrap());
        saved["keys"][0]["used"] = json!(1);
        let key = ClientKey::read(&saved["keys"][0]);
        let cases = mutations(&saved);
        let next = Arc::new(std::sync::Mutex::new(saved.clone()));
        let calls = Arc::new(AtomicUsize::new(0));
        let root = dir.path().to_owned();
        let changing = next.clone();
        let reached = calls.clone();
        let router = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
            if body["method"] == "tools/call" {
                reached.fetch_add(1, Ordering::SeqCst);
            }
            if body["method"] == phase {
                crate::storage::save_settings(&root, changing.lock().unwrap().clone()).unwrap();
            }
            async move { axum::Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"ok":true}})) }
        });
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        for (i, patch) in cases.into_iter().enumerate() {
            calls.store(0, Ordering::SeqCst);
            crate::storage::save_settings(dir.path(), saved.clone()).unwrap();
            *next.lock().unwrap() = patch.clone();
            let root = dir.path().to_owned();
            let input = Body::from_stream(futures_util::stream::once(async move {
                if phase == "body" {
                    crate::storage::save_settings(&root, patch).unwrap();
                }
                let call = |id| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"fs__read","arguments":{}}});
                Ok::<_, std::io::Error>(
                    json!([call(1),call(2),{"jsonrpc":"2.0","id":3,"method":"tools/list"}])
                        .to_string(),
                )
            }));
            let reply = handle_mcp_post(&state, &key, &HeaderMap::new(), input).await;
            let out: Value = serde_json::from_slice(
                &axum::body::to_bytes(reply.into_body(), 65536)
                    .await
                    .unwrap(),
            )
            .unwrap();
            let once = phase == "tools/call";
            assert_eq!(
                calls.load(Ordering::SeqCst),
                usize::from(once),
                "{phase} case {i}: {out}"
            );
            assert_eq!(
                out[0]["result"]["ok"] == true,
                once,
                "{phase} case {i}: {out}"
            );
            assert!(out[1]["error"].is_object());
            assert!(
                !out.to_string().contains("fs__read") && !out.to_string().contains("pg-fixture")
            );
            let mut observed = saved.clone();
            state.keys.overlay(&mut observed);
            assert_eq!(observed["keys"][0]["used"], 1);
            assert_eq!(
                observed["keys"][0]["requests"].as_u64().unwrap_or_default(),
                0
            );
        }
        task.abort();
    }
}
