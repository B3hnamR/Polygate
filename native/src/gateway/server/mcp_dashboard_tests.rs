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

#[tokio::test]
async fn dashboard_mcp_probe_is_unsaved_and_calls_use_the_saved_entry() {
    let f = fixture().await;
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
