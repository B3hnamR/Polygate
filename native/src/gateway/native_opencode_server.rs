//! Custom OpenCode Server uses one disposable session per completion.
use super::{
    native_exit_resolver::request_for_exit,
    native_server::StandaloneState,
    native_upstream::{Sent, Target},
};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) async fn complete(
    state: &StandaloneState,
    target: &Target<'_>,
    base: &str,
    body: &Value,
) -> Result<Sent, String> {
    let Some((provider, model)) = target
        .model
        .upstream_id
        .split_once('/')
        .filter(|(p, m)| !p.is_empty() && !m.is_empty())
    else {
        return Ok(Sent::Refused(
            400,
            "OpenCode server models must be provider/model IDs".into(),
        ));
    };
    let call = |method: Method, path: &str| -> Result<reqwest::RequestBuilder, String> {
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let req = request_for_exit(&state.backend.client, &target.exit, method, &url)?
            .timeout(target.timeout);
        Ok(
            match target.config["apiKey"].as_str().filter(|v| !v.is_empty()) {
                Some(key) => req.basic_auth("opencode", Some(key)),
                None => req,
            },
        )
    };
    let err = |e: reqwest::Error| e.without_url().to_string();
    let session = call(Method::POST, "/session")?
        .json(&json!({"title":"Polygate request"}))
        .send()
        .await
        .map_err(err)?;
    if !session.status().is_success() {
        return Ok(Sent::Refused(
            session.status().as_u16(),
            session.text().await.unwrap_or_default(),
        ));
    }
    let doc: Value = session.json().await.map_err(err)?;
    let id = doc["id"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'-' | b'_'))
        })
        .ok_or("Invalid OpenCode session ID")?;
    let path = format!("/session/{id}");
    let cleanup = call(Method::DELETE, &path)?.timeout(Duration::from_secs(5));
    // Dropping a cancelled request must also release the server session.
    struct Cleanup(Option<reqwest::RequestBuilder>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(r) = self.0.take() {
                tokio::spawn(async move {
                    let _ = r.send().await;
                });
            }
        }
    }
    let mut cleanup = Cleanup(Some(cleanup));
    let text = body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let text = m["content"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| m["content"].to_string());
            format!("{}: {text}", m["role"].as_str().unwrap_or("user"))
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let payload = json!({"model":{"providerID":provider,"modelID":model},"tools":{},"parts":[{"type":"text","text":text}]});
    let response = call(Method::POST, &format!("{path}/message"))?
        .json(&payload)
        .send()
        .await
        .map_err(err)?;
    let status = response.status().as_u16();
    super::native_retry::received(status,response.headers().get("retry-after").and_then(|v|v.to_str().ok()));
    let raw = response.text().await.map_err(err)?;
    if let Some(req) = cleanup.0.take() {
        let _ = req.send().await;
    }
    if !(200..300).contains(&status) {
        return Ok(Sent::Refused(status, raw));
    }
    let reply: Value = serde_json::from_str(&raw).map_err(|_| "Invalid OpenCode response")?;
    let content = reply["parts"]
        .as_array()
        .ok_or("Missing OpenCode parts")?
        .iter()
        .filter(|v| v["type"] == "text")
        .filter_map(|v| v["text"].as_str())
        .collect::<String>();
    let completion = json!({"id":format!("chatcmpl-{}",uuid::Uuid::new_v4()),"model":target.model.id,"choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}],"usage":{"prompt_tokens":reply["info"]["tokens"]["input"],"completion_tokens":reply["info"]["tokens"]["output"]}});
    super::native_upstream::from_text(200, completion.to_string())
}
