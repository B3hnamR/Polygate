use super::*;

#[tokio::test]
async fn public_endpoints_separate_admin_credentials_origin_and_readiness() {
    let f = fixture().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &str| client.get(format!("{}{path}", f.base));
    assert_eq!(get("/v1/models").send().await.unwrap().status(), 401);
    let admin = || get("/admin/state").bearer_auth("synthetic");
    assert_eq!(
        get("/admin/state")
            .bearer_auth(SECRET)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        admin()
            .header("origin", "https://evil.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        admin()
            .header("origin", &f.base)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let health = get("/healthz").send().await.unwrap();
    assert_eq!(health.status(), 200);
    let pkg: Value = serde_json::from_str(include_str!("../../../../package.json")).unwrap();
    assert_eq!(
        health.json::<Value>().await.unwrap()["version"],
        pkg["version"]
    );
    let ready = get("/readyz").send().await.unwrap();
    assert_eq!(ready.status(), 200);
    assert_eq!(ready.json::<Value>().await.unwrap()["status"], "ready");
    let chat = format!("{}/v1/chat/completions", f.base);
    let pre = client
        .request(reqwest::Method::OPTIONS, &chat)
        .header("origin", "https://app.example")
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(pre.status(), 204);
    assert_eq!(pre.headers()["access-control-allow-origin"], "*");
    assert!(
        pre.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .to_lowercase()
            .contains("authorization")
    );
    assert_eq!(
        f.client
            .post(&chat)
            .header("content-type", "application/json")
            .body("{broken")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    crate::storage::update_settings(&f.state_dir, |s| {
        s["enabled"] = json!(false);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(get("/readyz").send().await.unwrap().status(), 503);
    assert_eq!(
        f.send(
            "/v1/chat/completions",
            json!({"model":"oa/text","messages":[{"role":"user","content":"Hi"}]})
        )
        .await
        .0,
        503
    );
    assert_eq!(admin().send().await.unwrap().status(), 200);
    assert!(f.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn text_roundtrips_over_all_client_protocols_and_preserves_usage() {
    let f = fixture().await;
    for (path, mut body) in [
        (
            "/v1/chat/completions",
            json!({"model":"oa/text","messages":[{"role":"user","content":"Hello"}]}),
        ),
        ("/v1/responses", json!({"model":"oa/text","input":"Hello"})),
        (
            "/v1/messages",
            json!({"model":"oa/text","max_tokens":64,"messages":[{"role":"user","content":"Hello"}]}),
        ),
    ] {
        let reply = f.json(path, body.clone()).await;
        assert_eq!(f.last()["stream"], true);
        assert!(f.last()["messages"].to_string().contains("Hello"));
        body["stream"] = json!(true);
        let (status, text) = f.send(path, body).await;
        assert_eq!(status, 200);
        assert!(text.contains("hello"));
        match path {
            "/v1/responses" => {
                assert_eq!(reply["object"], "response");
                assert_eq!(reply["output"][0]["content"][0]["text"], "hello");
                assert!(
                    text.contains("response.output_text.delta")
                        && text.contains("response.completed")
                );
            }
            "/v1/messages" => {
                assert_eq!(reply["type"], "message");
                assert_eq!(reply["content"][0]["text"], "hello");
                assert!(text.contains("message_start") && text.contains("message_stop"));
            }
            _ => {
                assert_eq!(reply["choices"][0]["message"]["content"], "hello");
                assert_eq!(reply["usage"]["total_tokens"], 17, "{reply}");
                assert!(text.contains("data: [DONE]"));
            }
        }
    }
}

#[tokio::test]
async fn protocol_tool_results_retain_original_call_ids() {
    let f = fixture().await;
    for (path, body, expected) in [
        (
            "/v1/responses",
            json!({"model":"oa/text","input":[{"type":"function_call_output","call_id":"call-1","output":"done"}]}),
            "call-1",
        ),
        (
            "/v1/messages",
            json!({"model":"oa/text","max_tokens":64,"messages":[{"role":"user","content":[{"type":"tool_result","tool_use_id":"call-2","content":"done"}]}]}),
            "call-2",
        ),
    ] {
        f.json(path, body).await;
        assert!(
            f.last()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["tool_call_id"] == expected)
        );
    }
}

#[tokio::test]
async fn dashboard_checks_actual_listener_scheme_and_case_insensitive_host() {
    let f = fixture().await;
    let port = f.base.rsplit(':').next().unwrap();
    for (scheme, expected) in [("http", 200), ("https", 403)] {
        let reply = f.client.get(format!("{}/admin/whoami", f.base))
            .bearer_auth("synthetic")
            .header("host", format!("LOCALHOST:{port}"))
            .header("x-forwarded-proto", scheme)
            .header("origin", format!("{scheme}://localhost:{port}"))
            .send().await.unwrap();
        assert_eq!(reply.status(), expected);
    }
}
