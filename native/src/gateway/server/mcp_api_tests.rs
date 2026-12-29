use super::{
    native_mcp_http::tests::fixture,
    native_server::{StandaloneState, dispatch},
};
use axum::{
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
async fn send(
    s: &StandaloneState,
    path: &str,
    key: &str,
    body: String,
    status: u16,
) -> (Value, bool) {
    let req = Request::builder()
        .method(if body.is_empty() { "GET" } else { "POST" })
        .uri(path)
        .header("host", "localhost")
        .header("authorization", format!("Bearer {key}"))
        .body(Body::from(body))
        .unwrap();
    let resp = Box::pin(dispatch(State(s.clone()), req)).await;
    assert_eq!(resp.status(), status, "{path}");
    let session = resp.headers().contains_key("mcp-session-id");
    if resp.status() == StatusCode::ACCEPTED {
        return (Value::Null, session);
    }
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    (serde_json::from_slice(&bytes).unwrap(), session)
}
const KEY: &str = "pg-fixture";
fn rpc(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params,"id":0})
}

#[tokio::test]
async fn mcp_http_authentication_precedes_parsing_and_notification_sessions() {
    let (_dir, s, _, _) = fixture().await;
    let post = |v: Value, status| send(&s, "/mcp", KEY, v.to_string(), status);
    let init = rpc("initialize", json!({"protocolVersion":"2025-03-26"}));
    send(&s, "/mcp", "wrong", init.to_string(), 401).await;
    let (reply, sid) = post(init, 200).await;
    assert!(sid);
    assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(reply["result"]["serverInfo"]["name"], "polygate");
    assert!(reply["result"]["capabilities"]["tools"].is_object());
    assert_eq!(
        post(rpc("ping", json!({})), 200).await.0["result"],
        json!({})
    );
    assert_eq!(
        post(rpc("resources/list", json!({})), 200).await.0["error"]["code"],
        -32601
    );
    post(
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        202,
    )
    .await;
    send(&s, "/mcp", KEY, String::new(), 405).await;
    send(&s,"/mcp/%E0%A4%A",KEY,"{}".into(),400).await;
    let path = "/mcp/polygate";
    send(&s, path, "invalid", "[".into(), 401).await;
    assert_eq!(
        send(&s, path, KEY, "[".into(), 400).await.0["error"]["code"],
        -32700
    );
    let batch = json!([{"jsonrpc":"2.0","method":"initialize"},rpc("ping",json!({})),{"id":"bad"},{"id":null,"jsonrpc":"2.0","method":"initialize"},{"jsonrpc":"2.0","method":"other","id":"last"}]);
    let (out, sid) = send(&s, path, KEY, batch.to_string(), 200).await;
    assert!(!sid);
    assert_eq!(out.as_array().unwrap().len(), 3);
    assert_eq!(out[0]["id"], 0);
    assert_eq!(out[0]["result"], json!({}));
    assert_eq!(out[1]["id"], "bad");
    assert_eq!(out[1]["error"]["code"], -32600);
    assert_eq!(out[2]["id"], "last");
    assert_eq!(out[2]["error"]["code"], -32601);
    for n in [0, 101] {
        let (result, sid) = post(Value::Array(vec![rpc("initialize", json!({})); n]), 400).await;
        assert!(!sid);
        assert_eq!(result["error"]["code"], -32600);
    }
}
#[tokio::test]
async fn builtin_reports_and_hub_switches_follow_saved_configuration() {
    let (dir, s, _, mut config) = fixture().await;
    config["mcp"]["builtin"] = json!(true);
    config["routes"] = json!([{"id":"direct","kind":"direct","enabled":true}]);
    crate::storage::save_settings(dir.path(), config.clone()).unwrap();
    let post = |v: Value| send(&s, "/mcp", KEY, v.to_string(), 200);
    let list = rpc("tools/list", json!({}));
    let rows = post(list.clone()).await.0;
    for name in [
        "gateway_status",
        "list_models",
        "list_routes",
        "test_route",
        "recent_errors",
        "read_logs",
        "list_mcp_servers",
    ] {
        assert!(
            rows["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == format!("polygate__{name}")),
            "{name}"
        );
    }
    let call = |name: &str| {
        rpc(
            "tools/call",
            json!({"name":name,"arguments":{"route":"nowhere"}}),
        )
    };
    let status = post(call("polygate__gateway_status")).await.0;
    assert_eq!(status["result"]["structuredContent"]["enabled"], true);
    assert_eq!(
        status["result"]["structuredContent"]["routes"]["default"],
        "direct"
    );
    assert!(status["result"].get("isError").is_none());
    let routes = send(
        &s,
        "/mcp/polygate",
        KEY,
        call("list_routes").to_string(),
        200,
    )
    .await
    .0;
    let first = &routes["result"]["structuredContent"]["items"][0];
    assert_eq!(first["id"], "direct");
    assert_eq!(first["kind"], "direct");
    let bad = post(call("polygate__test_route")).await.0;
    assert_eq!(bad["result"]["isError"], true);
    assert!(
        bad["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("list_routes")
    );
    assert_eq!(
        post(call("polygate__nope")).await.0["error"]["code"],
        -32602
    );
    config["mcp"]["builtin"] = json!(false);
    crate::storage::save_settings(dir.path(), config.clone()).unwrap();
    assert!(
        !post(list.clone())
            .await
            .0
            .to_string()
            .contains("polygate__gateway_status")
    );
    config["mcp"]["enabled"] = json!(false);
    crate::storage::save_settings(dir.path(), config).unwrap();
    send(&s, "/mcp", KEY, list.to_string(), 404).await;
    assert!(
        super::mcp_exit::saved(&s, "fs")
            .unwrap_err()
            .contains("hub on")
    );
}
