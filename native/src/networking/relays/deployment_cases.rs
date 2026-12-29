use super::*;
use axum::{
    body::Bytes,
    http::{HeaderMap, Method, Uri},
};
use serde_json::Value;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "platform-secret-for-loopback";
struct Call {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
}
struct Mock {
    client: reqwest::Client,
    ep: Endpoints,
    calls: Arc<Mutex<Vec<Call>>>,
}
impl Mock {
    async fn new(replies: Vec<(u16, Value)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let seen = seen.clone();
                let replies = replies.clone();
                async move {
                    if method == Method::CONNECT {
                        return (StatusCode::BAD_GATEWAY, axum::Json(Value::Null));
                    }
                    let mut log = seen.lock().unwrap();
                    let (status, reply) = replies
                        .get(log.len())
                        .cloned()
                        .unwrap_or((500, Value::Null));
                    log.push(Call {
                        method,
                        uri,
                        headers,
                        body,
                    });
                    (StatusCode::from_u16(status).unwrap(), axum::Json(reply))
                }
            },
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::https(&base).unwrap())
            .build()
            .unwrap();
        let ep = Endpoints {
            vercel: base.clone(),
            cloudflare: format!("{base}/client/v4"),
            netlify: format!("{base}/api/v1"),
            deno: format!("{base}/v2"),
            poll_ms: 1,
            verify_ms: 0,
            verify_attempts: 1,
            worker_streak: 1,
        };
        Self { client, ep, calls }
    }
    fn take(&self) -> Vec<Call> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
    async fn deploy(
        &self,
        input: DeployInput,
    ) -> Result<super::super::native_relay_deploy::DeployResult, (u16, String)> {
        deploy_relay(&self.client, Exit::Direct {}, &self.ep, input).await
    }
}
fn input(platform: &str) -> DeployInput {
    DeployInput {
        platform: platform.into(),
        token: TOKEN.into(),
        name: Some("my-relay".into()),
        account_id: Some("a".repeat(32)),
        team_id: None,
        runtime: None,
        region: Some("fra1".into()),
        update: None,
    }
}
#[tokio::test]
async fn relay_rejects_bad_inputs_and_unconfirmed_ownership() {
    let m = Mock::new(vec![]).await;
    for (i, reason) in [
        (input("heroku"), "Choose"),
        (
            DeployInput {
                token: "x".into(),
                ..input("vercel")
            },
            "token",
        ),
        (
            DeployInput {
                account_id: Some("invalid".into()),
                ..input("cloudflare")
            },
            "Account ID",
        ),
    ] {
        let err = m.deploy(i).await.unwrap_err();
        assert_eq!(err.0, 400);
        assert!(err.1.contains(reason));
    }
    assert!(m.take().is_empty());
    for platform in ["cloudflare", "vercel"] {
        for status in [200, 401, 403, 429, 500, 503] {
            let m = Mock::new(vec![(status, json!({}))]).await;
            let error = m.deploy(input(platform)).await.unwrap_err();
            assert!(
                error.1.contains(if status == 200 {
                    "already exists"
                } else {
                    "could not confirm"
                }),
                "{error:?}"
            );
            let log = m.take();
            assert_eq!(log.len(), 1);
            assert_eq!(log[0].method, Method::GET);
            assert!(log[0].uri.path().ends_with("/my-relay"));
            assert_eq!(log[0].headers["authorization"], format!("Bearer {TOKEN}"));
            assert!(log[0].body.is_empty());
        }
    }
}

#[tokio::test]
async fn worker_cleanup_requires_confirmed_creation() {
    for (stage, message, methods) in [
        (0, "workers.dev address", "GET GET"),
        (1, "write failed", "GET GET PUT"),
        (2, "subdomain refused", "GET GET PUT POST DELETE"),
    ] {
        let mut replies = vec![
            (404, json!({})),
            (200, json!({"result":{"subdomain":"team"}})),
            (200, json!({"success":true})),
            (
                403,
                json!({"errors":[{"message":format!("{message} {TOKEN}")}]}),
            ),
            (200, json!({})),
        ];
        if stage == 0 {
            replies[1] = (200, json!({"result":{}}));
        }
        if stage == 1 {
            replies[2] = (503, json!({"errors":[{"message":message}]}));
        }
        let m = Mock::new(replies).await;
        let error = m.deploy(input("cloudflare")).await.unwrap_err();
        assert!(error.1.contains(message), "{error:?}");
        assert!(!error.1.contains(TOKEN));
        let log = m.take();
        assert_eq!(
            log.iter()
                .map(|c| c.method.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            methods
        );
        if stage == 2 {
            assert_eq!(log[4].uri, log[2].uri);
        }
    }
}
