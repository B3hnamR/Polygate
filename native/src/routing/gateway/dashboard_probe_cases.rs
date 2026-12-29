use super::*;
use crate::gateway::{model_registry::ModelState, native_route_test};
use axum::{Json, http::HeaderMap, routing::get};
use serde_json::Value;

#[tokio::test]
async fn dashboard_checks_list_then_chat_with_saved_auth_and_keep_models_unchanged() {
    for case in [
        "anonymous",
        "saved",
        "catalog500",
        "no-ready",
        "limited",
        "busy",
        "refused",
        "cut",
        "cancel",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let list = calls.clone();
        let chat = calls.clone();
        let check = move |headers: HeaderMap| {
            assert_eq!(
                headers.get("authorization").map(|v| v.to_str().unwrap()),
                (case == "saved").then_some("Bearer fixture")
            );
        };
        let app=Router::new().route("/models",get(move |headers:HeaderMap| async move {
            check(headers);
            assert_eq!(list.fetch_add(1,Ordering::SeqCst),0);
            if case=="catalog500" {return StatusCode::INTERNAL_SERVER_ERROR.into_response();}
            Json(json!({"data":[{"id":"a:free","isFree":true}]})).into_response()
        })).route("/chat/completions",post(move |headers:HeaderMap,Json(body):Json<Value>|async move{
            check(headers);
            assert_eq!(chat.fetch_add(1,Ordering::SeqCst),1);
            assert_eq!(body["model"],"a:free");
            assert_eq!(body["max_tokens"],8);
            match case {
                "cancel"=>std::future::pending().await,
                "limited"=>(StatusCode::TOO_MANY_REQUESTS,"PROMOTION_MODEL_LIMIT_REACHED").into_response(),
                "busy"=>(StatusCode::TOO_MANY_REQUESTS,"busy").into_response(),
                "refused"=>(StatusCode::FORBIDDEN,"denied").into_response(),
                _=>{
                    let end=if case=="cut"{Value::Null}else{json!("stop")};
                    let frame=json!({"choices":[{"index":0,"delta":{"content":"OK"},"finish_reason":end}]});
                    ( [("content-type","text/event-stream")],format!("data: {frame}\n\n")).into_response()
                }
            }
        }));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (state,_dir)=make_test_state(json!({
            "providers":[{"id":"kilo","kind":"kilo","enabled":true,"name":"Kilo Free","baseUrl":base,"apiKey":(if case=="saved"{"fixture"}else{""})}],
            "routes":[{"id":"direct","kind":"direct","enabled":true,"status":"healthy","failures":0}]
        })).await;
        let model_state = if case == "no-ready" {
            ModelState::Unavailable
        } else {
            ModelState::Available
        };
        state.models.upsert(ModelRecord {
            id: "kilo/a:free".into(),
            upstream_id: "a:free".into(),
            provider_id: "kilo".into(),
            name: "A (free)".into(),
            state: model_state.clone(),
            ..Default::default()
        });
        let before = crate::storage::load_settings(&state.backend.state_dir).unwrap();
        let request = json!({"id":"direct","providerId":"kilo"});
        let fut = native_route_test::handle(&state, &request);
        if case == "cancel" {
            tokio::time::timeout(Duration::from_secs(3),async {
                tokio::select!{
                    _=fut=>panic!("cancelled check returned"),
                    _=async {while calls.load(Ordering::SeqCst)<2{tokio::task::yield_now().await;}}=>{}
                }
            }).await.unwrap();
            assert_eq!(
                before,
                crate::storage::load_settings(&state.backend.state_dir).unwrap()
            );
            server.abort();
            continue;
        }
        let (_, reply) = fut.await;
        server.abort();
        let (expected, phrase) = match case {
            "limited" => ("limited", "limits anonymous use per address"),
            "busy" => ("busy", "was busy (HTTP 429)"),
            "refused" => ("refused", "refused the request to A (free) (HTTP 403)"),
            "cut" => ("incomplete", "ended before it was complete"),
            "catalog500" => ("unknown", "model list answered HTTP 500"),
            "no-ready" => ("unknown", "no Kilo Free model is ready"),
            _ => (
                "ok",
                "Direct connection: connected, and A (free) answered a small Kilo Free chat request.",
            ),
        };
        assert_eq!(reply["chat"], expected, "{case} {reply}");
        assert!(
            reply["summary"].as_str().unwrap().contains(phrase),
            "{case} {reply}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            if expected == "unknown" { 1 } else { 2 }
        );
        let model = state.models.get("kilo/a:free").unwrap();
        assert_eq!(model.state, model_state);
        assert_eq!(model.cooldown_until, 0.0);
        let after = crate::storage::load_settings(&state.backend.state_dir).unwrap();
        let route = &after["routes"][0];
        if expected == "ok" {
            assert_eq!(reply["ok"], true);
            assert_eq!(reply["model"], "A (free)");
            assert_eq!(route["status"], "healthy");
            assert!(route["latency"].is_number());
        }
        if case == "catalog500" {
            assert_eq!(route["status"], "HTTP 500");
        }
        if case == "cut" {
            assert_eq!(route["status"], "incomplete");
        }
    }
}
