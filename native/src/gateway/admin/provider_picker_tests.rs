use super::*;
use crate::gateway::native_protocol_tests::{Fixture, fixture};
use axum::{Json, Router, http::HeaderMap, routing::get};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

async fn server() -> (String, Arc<AtomicUsize>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", socket.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let hits = calls.clone();
    let app = Router::new().route(
        "/v1/models",
        get(move |headers: HeaderMap| async move {
            let index = hits.fetch_add(1, Ordering::SeqCst);
            if headers.get("authorization").and_then(|v| v.to_str().ok())
                != Some("Bearer synthetic-key")
            {
                return Err(StatusCode::UNAUTHORIZED);
            }
            let mut rows = vec!["alpha", "beta", "gamma", "delta"];
            if index >= 4 {
                rows.push("epsilon");
            }
            Ok(Json(
                json!({"data":rows.into_iter().map(|id|json!({"id":id})).collect::<Vec<_>>()}),
            ))
        }),
    );
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (base, calls)
}

async fn post(f: &Fixture, path: &str, body: Value, status: u16) -> Value {
    let response = f
        .client
        .post(format!("{}/admin/{path}", f.base))
        .bearer_auth("synthetic")
        .json(&body)
        .send()
        .await
        .unwrap();
    let code = response.status().as_u16();
    let reply = response.json::<Value>().await.unwrap();
    assert_eq!(code, status, "{path} {:?}", reply.get("error"));
    reply
}
const DETECT: &str = "providers/detect";

#[tokio::test]
async fn unsaved_picker_checks_upstream_status_without_saving_or_echoing_keys() {
    let f = fixture().await;
    let (url, _) = server().await;
    let before = crate::storage::load_settings(&f.state_dir);
    let request =
        |key: &str| json!({"kind":"openai","baseUrl":url,"apiKey":key,"routeId":"direct"});
    assert_eq!(
        post(&f, DETECT, request("synthetic-key"), 200).await["models"],
        json!(["alpha", "beta", "delta", "gamma"])
    );
    let err = post(&f, DETECT, request("wrong-key"), 502).await;
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Check the API key")
    );
    assert!(!err.to_string().contains("wrong-key"));
    post(&f, DETECT, json!({"baseUrl":format!("{url}/wrong")}), 502).await;
    post(&f, DETECT, json!({"baseUrl":url,"kind":"opencode"}), 400).await;
    assert_eq!(before, crate::storage::load_settings(&f.state_dir));
}

#[tokio::test]
async fn saved_picker_keeps_keys_on_origin_and_refreshes_selected_and_extra_models() {
    let f = fixture().await;
    let (url, hits) = server().await;
    let (other, foreign) = server().await;
    let saved = post(
        &f,
        "providers",
        json!({"kind":"openai","name":"Picky","idPrefix":"picky","baseUrl":url,
        "apiKey":"synthetic-key","routeId":"direct","models":[],"selected":["alpha","gamma"]}),
        200,
    )
    .await;
    assert_eq!(saved["id"], "picky");
    let refresh = async |expected: &[&str]| {
        post(&f, "discover", json!({"providerId":"picky"}), 200).await;
        let ids = f
            .state
            .models
            .all()
            .into_iter()
            .filter(|m| {
                m.provider_id == "picky"
                    && m.state != crate::gateway::model_registry::ModelState::Unavailable
            })
            .map(|m| m.upstream_id)
            .collect::<Vec<_>>();
        assert_eq!(ids, expected);
    };
    refresh(&["alpha", "gamma"]).await;
    let detect = |base: &str| json!({"id":"picky","kind":"openai","baseUrl":base,"apiKey":MASK});
    assert_eq!(
        post(&f, DETECT, detect(&url), 200).await["models"],
        json!(["alpha", "beta", "delta", "gamma"])
    );
    post(&f, DETECT, detect(&other), 400).await;
    assert_eq!(foreign.load(Ordering::SeqCst), 0);
    post(
        &f,
        "providers",
        json!({"id":"picky","selected":["alpha","beta"],"apiKey":MASK}),
        200,
    )
    .await;
    refresh(&["alpha", "beta"]).await;
    assert!(f.state.models.get("picky/gamma").is_none());
    post(
        &f,
        "providers",
        json!({"id":"picky","enabled":true,"apiKey":MASK}),
        200,
    )
    .await;
    post(
        &f,
        "providers",
        json!({"id":"picky","models":["hidden-one"]}),
        200,
    )
    .await;
    refresh(&["alpha", "beta", "hidden-one"]).await;
    post(
        &f,
        "providers",
        json!({"id":"picky","models":[],"selected":[]}),
        200,
    )
    .await;
    refresh(&["alpha", "beta", "delta", "epsilon", "gamma"]).await;
    let settings = crate::storage::load_settings(&f.state_dir).unwrap();
    let saved = settings["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "picky")
        .unwrap();
    assert!(saved.get("selected").is_none());
    assert_eq!(
        f.state.models.get("picky/hidden-one").unwrap().state,
        crate::gateway::model_registry::ModelState::Unavailable
    );
    crate::storage::update_settings(&f.state_dir, |s| {
        s["routes"][0]["enabled"] = json!(false);
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    post(&f, DETECT, detect(&url), 400).await;
    assert_eq!(hits.load(Ordering::SeqCst), 5);
}
