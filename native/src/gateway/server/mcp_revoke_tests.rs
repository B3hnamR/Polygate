use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone)]
enum Change {
    Save(Value),
    ReplaceKey,
    ReplaceServer,
}

impl Change {
    fn apply(
        self,
        root: &std::path::Path,
        keys: &super::super::native_keys::KeyGate,
        hub: &super::super::mcp_hub::McpHub,
    ) {
        match self {
            Self::Save(value) => crate::storage::save_settings(root, value).unwrap(),
            Self::ReplaceServer => hub.upsert_server(hub.server_entry("fs").unwrap()),
            Self::ReplaceKey => keys.invalidate_identity("k1"),
        }
    }
}

fn mutations(saved: &Value) -> Vec<Change> {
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
        .into_iter()
        .map(Change::Save)
        .chain([Change::ReplaceKey, Change::ReplaceServer])
        .collect()
}

#[tokio::test]
async fn stale_servers_are_hidden_and_calls_stop_during_initialization_or_between_batch_items() {
    for phase in ["body", "initialize", "tools/call", "expiry", "reconnect"] {
        let (dir, state, _, mut saved) = tests::fixture().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = &mut saved["mcp"]["servers"][0];
        server["command"] = Value::Null;
        server["url"] = json!(format!("http://{}/rpc", listener.local_addr().unwrap()));
        state
            .mcp
            .upsert_server(serde_json::from_value(server.clone()).unwrap());
        tests::seed_tools(&state.mcp);
        saved["keys"][0]["used"] = json!(1);
        state.keys.forget("k1");
        let cases = mutations(&saved);
        let next = Arc::new(std::sync::Mutex::new(Change::Save(saved.clone())));
        let calls = Arc::new(AtomicUsize::new(0));
        let root = dir.path().to_owned();
        let changing = next.clone();
        let keys = state.keys.clone();
        let hub = state.mcp.clone();
        let reached = calls.clone();
        let inits = Arc::new(AtomicUsize::new(0));
        let opened = inits.clone();
        let router = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
            use axum::response::IntoResponse;
            let rpc = body["method"].as_str().unwrap();
            let init = rpc == "initialize";
            let expired = rpc == "tools/call" && matches!(phase, "expiry" | "reconnect");
            if init {
                opened.fetch_add(1, Ordering::SeqCst);
            }
            if rpc == "tools/call" {
                reached.fetch_add(1, Ordering::SeqCst);
            }
            if rpc == phase
                || (phase == "expiry" && expired)
                || (phase == "reconnect" && init && opened.load(Ordering::SeqCst) == 2)
            {
                changing.lock().unwrap().clone().apply(&root, &keys, &hub);
            }
            async move {
                if expired {
                    return StatusCode::NOT_FOUND.into_response();
                }
                (
                    [("mcp-session-id", "fixture-session")],
                    axum::Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"ok":true}})),
                )
                    .into_response()
            }
        });
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        for (i, patch) in cases.into_iter().enumerate() {
            calls.store(0, Ordering::SeqCst);
            inits.store(0, Ordering::SeqCst);
            crate::storage::save_settings(dir.path(), saved.clone()).unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("x-api-key", "pg-fixture".parse().unwrap());
            let key = state.keys.authorize(dir.path(), &headers, false).unwrap();
            *next.lock().unwrap() = patch.clone();
            let root = dir.path().to_owned();
            let keys = state.keys.clone();
            let hub = state.mcp.clone();
            let input = Body::from_stream(futures_util::stream::once(async move {
                if phase == "body" {
                    patch.apply(&root, &keys, &hub);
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
                usize::from(once || matches!(phase, "expiry" | "reconnect")),
                "{phase} case {i}: {out}"
            );
            assert_eq!(
                out[0]["result"]["ok"] == true,
                once,
                "{phase} case {i}: {out}"
            );
            assert_eq!(out[1]["error"]["code"], -32602, "{phase} {i}: {out}");
            if !once {
                assert_eq!(out[0]["error"]["code"], -32602);
            }
            if out[2]["error"].is_object() {
                assert_eq!(out[2]["error"]["code"], -32602);
            } else {
                assert!(out[2]["result"]["tools"].as_array().unwrap().is_empty());
            }
            assert_eq!(
                inits.load(Ordering::SeqCst),
                match phase {
                    "body" => 0,
                    "reconnect" => 2,
                    _ => 1,
                },
                "{phase}: {out}"
            );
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

#[tokio::test]
async fn negotiated_session_expires_once_and_builtin_grants_are_rechecked() {
    use axum::response::IntoResponse;
    for scenario in ["retry", "repeat", "stateless", "builtin"] {
        let (dir, state, key, mut saved) = tests::fixture().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        saved["mcp"]["builtin"] = json!(true);
        let entry = &mut saved["mcp"]["servers"][0];
        entry["command"] = Value::Null;
        entry["url"] = json!(format!("http://{}/rpc", listener.local_addr().unwrap()));
        state
            .mcp
            .upsert_server(serde_json::from_value(entry.clone()).unwrap());
        tests::seed_tools(&state.mcp);
        crate::storage::save_settings(dir.path(), saved.clone()).unwrap();
        let counts = Arc::new(std::sync::Mutex::new((0, 0, 0)));
        let hits = counts.clone();
        let root = dir.path().to_owned();
        let router = axum::Router::new().fallback(
            move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
                let mut hits = hits.lock().unwrap();
                let response =
                    axum::Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"ok":true}}));
                let out = if body["method"] == "initialize" {
                    hits.0 += 1;
                    if scenario == "stateless" {
                        response.into_response()
                    } else {
                        (
                            [("mcp-session-id", format!("session-{}", hits.0))],
                            response,
                        )
                            .into_response()
                    }
                } else {
                    hits.1 += 1;
                    if scenario != "stateless" {
                        assert_eq!(headers["mcp-session-id"], format!("session-{}", hits.0));
                    }
                    if scenario == "repeat" || (scenario != "builtin" && hits.1 == 1) {
                        StatusCode::NOT_FOUND.into_response()
                    } else {
                        hits.2 += 1;
                        if scenario == "builtin" {
                            crate::storage::update_settings(&root, |s| {
                                s["mcp"]["builtinKeys"] = json!(["other"]);
                                Ok::<_, ()>(())
                            })
                            .unwrap()
                            .unwrap();
                        }
                        response.into_response()
                    }
                };
                async move { out }
            },
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        let call = |name: &str, id| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name}});
        let mut batch = vec![call("fs__read", 1)];
        if scenario == "builtin" {
            batch.push(call("polygate__gateway_status", 2));
            batch.push(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}));
        }
        let reply = handle_mcp_post(
            &state,
            &key,
            &HeaderMap::new(),
            Body::from(json!(batch).to_string()),
        )
        .await;
        let out: Value = serde_json::from_slice(
            &axum::body::to_bytes(reply.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        let expected = match scenario {
            "repeat" => (2, 2, 0),
            "stateless" => (1, 1, 0),
            "builtin" => (1, 1, 1),
            _ => (2, 2, 1),
        };
        assert_eq!(*counts.lock().unwrap(), expected, "{scenario}: {out}");
        assert_eq!(out[0]["result"]["ok"] == true, expected.2 == 1);
        if scenario == "builtin" {
            assert_eq!(out[1]["error"]["code"], -32602);
            let tools = out[2]["result"]["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["name"], "fs__read");
        }
        state.keys.overlay(&mut saved);
        for field in ["used", "requests", "lastUsed"] {
            assert_eq!(saved["keys"][0][field].as_u64().unwrap_or_default(), 0);
        }
        task.abort();
    }
}

#[tokio::test]
async fn invalid_rpc_does_not_dispatch_or_increment_counters() {
    let (_dir, state, key, mut saved) = tests::fixture().await;
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"unknown-method"}),
        json!({"jsonrpc":"invalid","id":2,"method":"tools/call"}),
    ] {
        let reply = handle_mcp_post(
            &state,
            &key,
            &HeaderMap::new(),
            Body::from(request.to_string()),
        )
        .await;
        let out: Value = serde_json::from_slice(
            &axum::body::to_bytes(reply.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(out["error"].is_object());
        state.keys.overlay(&mut saved);
        for field in ["used", "requests", "lastUsed"] {
            assert_eq!(saved["keys"][0][field].as_u64().unwrap_or_default(), 0);
        }
    }
}

#[tokio::test]
async fn copied_key_fields_are_not_admission_and_edits_revoke_identical_keys() {
    let (dir, state, admitted, saved) = tests::fixture().await;
    let copy = ClientKey::read(&saved["keys"][0]);
    assert!(live_settings(&state, &admitted).is_some());
    assert!(live_settings(&state, &copy).is_none());
    let body = Body::from(json!({"id":"k1"}).to_string());
    let response = super::super::native_key_routes::try_handle(
        &state,
        &axum::http::Method::POST,
        "/admin/keys/update",
        body,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(live_settings(&state, &admitted).is_none());
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", "pg-fixture".parse().unwrap());
    let fresh = state.keys.authorize(dir.path(), &headers, false).unwrap();
    assert!(live_settings(&state, &fresh).is_some());
    let mut view = saved;
    state.keys.overlay(&mut view);
    for field in ["used", "requests", "lastUsed"] {
        assert_eq!(view["keys"][0][field].as_u64().unwrap_or_default(), 0);
    }
}

#[tokio::test]
async fn mcp_batches_bound_input_and_ignore_notifications_in_order() {
    let (_dir, state, key, _) = tests::fixture().await;
    let ping = json!({"jsonrpc":"2.0","id":0,"method":"ping"});
    let batch = json!([null,123,{},ping,{"jsonrpc":"2.0","method":"ping","id":null},{"id":1},
        {"jsonrpc":"2.0","method":"tools/call","params":{"name":"fs__read"}},ping]);
    for (body,oversize) in [(Body::from(batch.to_string()),false),(Body::from(vec![0u8;4194305]),true)] {
        let reply = handle_mcp_post(&state,&key,&HeaderMap::new(),body).await;
        let out: Value = serde_json::from_slice(&axum::body::to_bytes(reply.into_body(),65536).await.unwrap()).unwrap();
        if oversize {
            assert_eq!(out["error"]["message"],"Payload too large");
        } else {
            assert_eq!(out.as_array().unwrap().len(),6);
            for i in 0..3 {
                assert!(out[i]["id"].is_null());
                assert_eq!(out[i]["error"]["code"], -32600);
            }
            assert_eq!(out[3]["id"],0);
            assert_eq!(out[4]["id"],1);
            assert_eq!(out[4]["error"]["code"],-32600);
            assert_eq!(out[5],out[3]);
        }
    }
}
