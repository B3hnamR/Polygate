use crate::gateway::native_protocol_tests::{Fixture, fixture};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn admin(f: &Fixture, path: &str, data: Value) -> Value {
    let response = f
        .client
        .post(format!("{}/admin/mcp/{path}", f.base))
        .bearer_auth("synthetic")
        .json(&data)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(status.is_success(), "{status} {text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn dashboard_import_keeps_disabled_servers_and_reports_bad_entries() {
    let f = fixture().await;
    let config = json!({"mcpServers":{"Fixture Two":{"url":"http://127.0.0.1:1/mcp","enabled":false},"broken":{},"old":{"url":"https://example.invalid/sse","enabled":false}}});
    let result = admin(&f, "import", json!({"config":config.to_string()})).await;
    assert_eq!(result["added"], json!(["fixture-two", "old"]));
    assert_eq!(
        result["skipped"],
        json!([{"name":"broken","reason":"It has neither an address nor a command"}])
    );
    let saved = f.state.mcp.server_entry("fixture-two").unwrap();
    assert!(!saved.enabled);
    assert_eq!(saved.transport, "http");
    assert_eq!(f.state.mcp.server_entry("old").unwrap().transport, "sse");
    let settings = crate::storage::load_settings(&f.state_dir).unwrap();
    assert!(
        settings["mcp"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "fixture-two" && entry["enabled"] == false)
    );
}

async fn upstream() -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app=Router::new().route("/mcp",post(|Json(req):Json<Value>|async move{
        let result=match req["method"].as_str().unwrap(){
            "initialize"=>json!({"serverInfo":{"name":"fixture","version":"1","extra":"private-fixture"}}),
            "tools/list"=>json!({"tools":[{"name":"echo"},{"name":"add"}]}),
            "tools/call"=>json!({"content":[{"type":"text","text":format!("echo: {}",req["params"]["arguments"]["text"].as_str().unwrap())}]}),
            _=>json!({})
        };
        Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }));
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    (base, task)
}
#[tokio::test]
async fn dashboard_mcp_probe_is_unsaved_and_calls_use_the_saved_entry() {
    let f = fixture().await;
    let (base, task) = upstream().await;
    let spec = json!({"name":"trial","transport":"http","url":format!("{base}/mcp")});
    let trial = admin(&f, "test", spec.clone()).await;
    assert_eq!(trial["ok"], true, "{trial}");
    assert_eq!(trial["serverInfo"], json!({"name":"fixture","version":"1"}));
    assert_eq!(trial["tools"][0]["name"], "echo");
    assert_eq!(trial["tools"][1]["name"], "add");
    let bad = admin(
        &f,
        "test",
        json!({"name":"trial","transport":"http","url":format!("{base}/missing")}),
    )
    .await;
    assert_eq!(bad["ok"], false);
    assert!(bad["error"].as_str().unwrap().contains("HTTP 404"));
    assert!(f.state.mcp.server_entry("trial").is_none());
    let mut saved = spec;
    saved["id"] = json!("trial");
    admin(&f, "servers", saved).await;
    let reply = admin(
        &f,
        "call",
        json!({"server":"trial","tool":"echo","arguments":{"text":"from dashboard"}}),
    )
    .await;
    assert_eq!(reply["content"][0]["text"], "echo: from dashboard");
    let list = admin(
        &f,
        "call",
        json!({"server":"polygate","tool":"list_mcp_servers","arguments":{}}),
    )
    .await;
    assert!(
        list["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["name"] == "trial")
    );
    task.abort();
}

async fn rpc(f: &Fixture, key: &str, method: &str, params: Value) -> Value {
    let res = f
        .client
        .post(format!("{}/mcp", f.base))
        .bearer_auth(key)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .unwrap();
    let status = res.status();
    let body = res.text().await.unwrap();
    assert!(status.is_success(), "{status} {body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn dashboard_mcp_access_changes_take_effect_without_resetting_server() {
    let f = fixture().await;
    let (base, task) = upstream().await;
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    settings["keys"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"other","value":"pg_other","enabled":true}));
    crate::storage::save_settings(&f.state_dir, settings).unwrap();
    admin(&f, "settings", json!({"enabled":true,"builtin":true})).await;
    admin(
        &f,
        "servers",
        json!({"id":"srv","name":"trial","transport":"http","url":format!("{base}/mcp")}),
    )
    .await;
    admin(&f, "servers/reconnect", json!({"id":"srv"})).await;
    let params = json!({"name":"srv__echo","arguments":{"text":"client"}});
    let no_key = reqwest::Client::new()
        .post(format!("{}/mcp", f.base))
        .json(&json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":params}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_key.status(), 401);
    let key = "pg_synthetic";
    let call = rpc(&f, key, "tools/call", params).await;
    assert_eq!(
        call["result"]["content"][0]["text"], "echo: client",
        "{call}"
    );
    let status = rpc(
        &f,
        key,
        "tools/call",
        json!({"name":"polygate__gateway_status","arguments":{}}),
    )
    .await;
    assert!(
        status["result"].is_object() && status["result"]["isError"] != true,
        "{status}"
    );
    let mut snapshot = crate::storage::load_settings(&f.state_dir).unwrap();
    f.state.keys.overlay(&mut snapshot);
    for field in ["used", "requests", "lastUsed"] {
        assert_eq!(snapshot["keys"][0][field].as_u64().unwrap_or_default(), 0);
    }
    let names = |v: &Value, name: &str| {
        v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == name)
    };
    assert!(names(
        &rpc(&f, "pg_other", "tools/list", json!({})).await,
        "srv__add"
    ));
    admin(
        &f,
        "servers/tools",
        json!({"id":"srv","disabledTools":["add"]}),
    )
    .await;
    let tools = rpc(&f, key, "tools/list", json!({})).await;
    assert!(names(&tools, "srv__echo") && !names(&tools, "srv__add"));
    assert_eq!(
        rpc(
            &f,
            key,
            "tools/call",
            json!({"name":"srv__add","arguments":{}})
        )
        .await["error"]["code"],
        -32602
    );
    admin(&f, "servers", json!({"id":"srv","keys":["k"]})).await;
    assert!(!names(
        &rpc(&f, "pg_other", "tools/list", json!({})).await,
        "srv__echo"
    ));
    assert!(names(
        &rpc(&f, key, "tools/list", json!({})).await,
        "srv__echo"
    ));
    admin(&f, "servers/toggle", json!({"id":"srv","enabled":false})).await;
    admin(&f, "servers", json!({"id":"srv","keys":[]})).await;
    assert!(!names(
        &rpc(&f, key, "tools/list", json!({})).await,
        "srv__echo"
    ));
    let entry = f.state.mcp.server_entry("srv").unwrap();
    assert_eq!(entry.name, "trial");
    assert!(!entry.enabled);
    assert_eq!(
        f.state.mcp.server_view("srv").unwrap()["status"]["state"],
        "off"
    );
    task.abort();
}

#[tokio::test]
async fn dashboard_masks_remote_login_in_both_save_and_list_responses() {
    let f = fixture().await;
    let url = "https://fixture-user:fixture-password@example.invalid/mcp?token=fixture-token";
    let view = admin(
        &f,
        "servers",
        json!({
            "id":"masked","name":"masked","transport":"http","enabled":false,"url":url
        }),
    )
    .await;
    let list: Value = f
        .client
        .get(format!("{}/admin/mcp", f.base))
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    for response in [view, list] {
        let body = response.to_string();
        assert!(body.contains("example.invalid"));
        for secret in ["fixture-user", "fixture-password", "fixture-token"] {
            assert!(!body.contains(secret));
        }
    }
    assert_eq!(
        f.state.mcp.server_entry("masked").unwrap().url.as_deref(),
        Some(url)
    );
}

#[tokio::test]
async fn dashboard_call_uses_saved_address_and_stops_when_server_is_disabled() {
    use crate::gateway::mcp_exit::dashboard_call;
    use std::sync::Arc;
    use tokio::{
        sync::Notify,
        time::{Duration, timeout},
    };
    let f = fixture().await;
    let entered = Arc::new(Notify::new());
    let signal = entered.clone();
    let app = Router::new().route(
        "/{path}",
        post(
            move |axum::extract::Path(path): axum::extract::Path<String>,
                  Json(doc): Json<Value>| {
                let signal = signal.clone();
                async move {
                    if doc["method"] == "tools/call" && path == "slow" {
                        signal.notify_one();
                        std::future::pending::<()>().await;
                    }
                    Json(json!({"jsonrpc":"2.0","id":doc["id"],"result":{"path":path,"tools":[]}}))
                }
            },
        ),
    );
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let mut settings = crate::storage::load_settings(&f.state_dir).unwrap();
    let original =
        json!({"id":"trial","enabled":true,"transport":"http","url":format!("{base}/first")});
    f.state
        .mcp
        .upsert_server(serde_json::from_value(original.clone()).unwrap());
    settings["mcp"] = json!({"enabled":true,"servers":[original]});
    for path in ["first", "second", "slow"] {
        settings["mcp"]["servers"][0]["url"] = json!(format!("{base}/{path}"));
        crate::storage::save_settings(&f.state_dir, settings.clone()).unwrap();
        if path != "slow" {
            let result = admin(
                &f,
                "call",
                json!({"server":"trial","tool":"where","arguments":{}}),
            )
            .await;
            assert_eq!(result["path"], path);
        }
    }
    let call = dashboard_call(&f.state, "trial", "where", json!({}));
    tokio::pin!(call);
    tokio::select! {
        _=entered.notified()=>{},
        res=&mut call=>panic!("call finished early {res:?}"),
        _=tokio::time::sleep(Duration::from_secs(3))=>panic!("no tool call"),
    }
    let mut entry = f.state.mcp.server_entry("trial").unwrap();
    let mut unrelated = entry.clone();
    unrelated.id = "independent".into();
    f.state.mcp.upsert_server(unrelated.clone());
    let other = f.state.mcp.watch_call(&unrelated).unwrap();
    entry.enabled = false;
    f.state.mcp.upsert_server(entry);
    assert!(
        timeout(Duration::from_secs(1), call)
            .await
            .unwrap()
            .unwrap_err()
            .contains("changed")
    );
    assert!(!other.has_changed().unwrap());
    assert!(
        dashboard_call(&f.state, "trial", "where", json!({}))
            .await
            .is_err()
    );
    task.abort();
}
