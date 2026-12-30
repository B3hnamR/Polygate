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
                        return (
                            StatusCode::BAD_GATEWAY,
                            [("x-relay-runtime", "fixture")],
                            axum::Json(Value::Null),
                        );
                    }
                    let (status, reply) = {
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
                        (status, reply)
                    };
                    if status == 0 {
                        std::future::pending::<()>().await;
                    }
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [("x-relay-runtime", "fixture")],
                        axum::Json(reply),
                    )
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
            verification_fixture: None,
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
    for platform in ["cloudflare", "vercel", "deno"] {
        for status in [200, 401, 403, 429, 500, 503] {
            let m = Mock::new(vec![(status, json!({}))]).await;
            let error = m.deploy(input(platform)).await.unwrap_err();
            let (code, message) = match status {
                200 => (409, "already exists"),
                401 | 403 => (400, "check the token and its permissions"),
                _ => (502, "could not confirm"),
            };
            assert_eq!(error.0, code, "{error:?}");
            assert!(error.1.contains(message), "{error:?}");
            assert!(!error.1.contains(TOKEN));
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

impl Call {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

#[tokio::test]
async fn netlify_upload_sequence_and_cleanup() {
    let replies = vec![
        (
            200,
            json!({"id":"s1","account_id":"acct","default_domain":"my-relay.netlify.app"}),
        ),
        (200, json!({})),
        (200, json!([])),
        (
            200,
            json!({"id":"d1","state":"uploading","required":["index"]}),
        ),
        (200, json!({})),
        (200, json!({})),
        (200, json!({"state":"ready"})),
    ];
    let m = Mock::new(replies.clone()).await;
    let result = m.deploy(input("netlify")).await.unwrap();
    assert!(result.buffered);
    assert_eq!(
        result.url,
        "https://my-relay.netlify.app/.netlify/functions/relay"
    );
    assert_eq!(result.runtime, "node-bun-ciphers");
    let log = m.take();
    assert_eq!(
        log.iter()
            .map(|c| format!(
                "{} {}",
                c.method,
                c.uri.path().trim_start_matches("/api/v1")
            ))
            .collect::<Vec<_>>(),
        [
            "POST /sites",
            "PATCH /sites/s1",
            "POST /accounts/acct/env",
            "POST /sites/s1/deploys",
            "PUT /deploys/d1/files/index.html",
            "PUT /deploys/d1/functions/relay",
            "GET /deploys/d1"
        ]
    );
    assert_eq!(log[1].json(), json!({"sso_login":false}));
    assert_eq!(log[2].json()[0]["values"][0]["value"], result.access_token);
    assert!(log[5].body.starts_with(b"PK\x03\x04"));
    assert!(String::from_utf8_lossy(&log[5].body).contains("exports.handler"));
    for stage in 1..replies.len() {
        let mut failed = replies[..stage].to_vec();
        failed.extend([(500, json!({"message":"nope"})), (204, json!(null))]);
        let m = Mock::new(failed).await;
        let err = m.deploy(input("netlify")).await.unwrap_err();
        assert!(err.1.contains("nope"), "{err:?}");
        let calls = m.take();
        assert_eq!(calls.len(), stage + 2);
        assert_eq!(calls[stage + 1].method, Method::DELETE);
        assert_eq!(calls[stage + 1].uri.path(), "/api/v1/sites/s1");
    }
}

#[tokio::test]
async fn deno_failed_revision_removes_only_newly_created_app() {
    use super::super::native_relay_deploy::DeployUpdate;
    for update in [false, true] {
        let mut replies = vec![];
        let mut i = input("deno");
        i.account_id = Some("acme".into());
        if update {
            i.update = Some(DeployUpdate {
                site_id: Some("app_bad".into()),
                access: "existing-access".into(),
            });
        } else {
            replies.extend([(404, json!({})), (200, json!({"id":"app_bad"}))]);
        }
        replies.extend([
            (200, json!({"id":"rev_bad","status":"queued"})),
            (200, json!({"status":"failed"})),
            (200, json!({})),
        ]);
        let m = Mock::new(replies).await;
        let err = m.deploy(i).await.unwrap_err();
        assert!(err.1.contains("status \"failed\""), "{err:?}");
        let calls = m.take();
        let deleted = calls
            .iter()
            .filter(|c| c.method == Method::DELETE)
            .map(|c| c.uri.path())
            .collect::<Vec<_>>();
        if update {
            assert!(deleted.is_empty());
        } else {
            assert_eq!(deleted, ["/v2/apps/app_bad"]);
        }
    }
}

#[test]
fn stored_zip_matches_independent_crc_and_directory_offsets() {
    let files = [("a.js", "exports.x = 1;\n"), ("dir/b.txt", "héllo")];
    let z = store_zip(&files);
    let u32_at = |pos: usize| u32::from_le_bytes(z[pos..pos + 4].try_into().unwrap());
    let u16_at = |pos: usize| u16::from_le_bytes(z[pos..pos + 2].try_into().unwrap()) as usize;
    let end = z.len() - 22;
    assert_eq!(u32_at(end), 0x06054b50);
    assert_eq!(u16_at(end + 10), 2);
    let mut pos = 0;
    // Known answers computed independently with node:zlib.crc32.
    for ((name, data), crc) in files.into_iter().zip([993417815, 2654700086]) {
        assert_eq!(u32_at(pos), 0x04034b50);
        assert_eq!(u32_at(pos + 14), crc);
        assert_eq!(u32_at(pos + 18) as usize, data.len());
        assert_eq!(u16_at(pos + 26), name.len());
        pos += 30;
        assert_eq!(&z[pos..pos + name.len()], name.as_bytes());
        pos += name.len();
        assert_eq!(&z[pos..pos + data.len()], data.as_bytes());
        pos += data.len();
    }
    assert_eq!(u32_at(end + 16) as usize, pos);
    assert_eq!(u32_at(pos), 0x02014b50);
}

#[tokio::test]
async fn vercel_runtime_payload_polling_and_build_errors() {
    for runtime in [None, Some("node"), Some("bun")] {
        let m=Mock::new(vec![(404,json!({})),(200,json!({"id":"dep","readyState":"QUEUED"})),(200,json!({"readyState":"READY","alias":["my-relay-team.vercel.app","my-relay.vercel.app"]}))]).await;
        let result = m
            .deploy(DeployInput {
                runtime: runtime.map(str::to_string),
                ..input("vercel")
            })
            .await
            .unwrap();
        assert_eq!(result.url, "https://my-relay.vercel.app");
        let calls = m.take();
        assert_eq!(calls[2].uri.path(), "/v13/deployments/dep");
        let body = calls[1].json();
        assert_eq!(body["target"], "production");
        assert_eq!(body["env"]["POLYGATE_RELAY_TOKEN"], result.access_token);
        assert_eq!(body["projectSettings"]["serverlessFunctionRegion"], "fra1");
        let file = |name: &str| {
            body["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["file"] == name)
                .unwrap()["data"]
                .as_str()
                .unwrap()
        };
        assert!(file("api/relay.js").contains("x-relay-runtime"));
        let cfg: Value = serde_json::from_str(file("vercel.json")).unwrap();
        let pkg: Value = serde_json::from_str(file("package.json")).unwrap();
        assert_eq!(cfg["regions"], json!(["fra1"]));
        assert_eq!(cfg["functions"]["api/relay.js"]["maxDuration"], 300);
        if runtime == Some("node") {
            assert_eq!(result.runtime, "node-bun-ciphers");
            assert!(cfg.get("bunVersion").is_none());
            assert_eq!(pkg["type"], "module");
        } else {
            assert_eq!(result.runtime, "bun");
            assert_eq!(cfg["bunVersion"], "1.x");
            assert!(pkg.get("type").is_none());
        }
    }
    let m = Mock::new(vec![
        (404, json!({})),
        (200, json!({"id":"dep","readyState":"QUEUED"})),
        (
            200,
            json!({"readyState":"ERROR","errorMessage":format!("Build failed {TOKEN}")}),
        ),
    ])
    .await;
    let err = m.deploy(input("vercel")).await.unwrap_err();
    assert!(err.1.contains("Build failed"));
    assert!(!err.1.contains(TOKEN));
}

#[tokio::test]
async fn vercel_plan_team_scope_pagination_and_limits() {
    for plan in ["hobby", "pro"] {
        let hobby = plan == "hobby";
        let m = Mock::new(vec![
            (
                200,
                json!({"teams":[{"id":"team_1","slug":"me","billing":{"plan":plan}}]}),
            ),
            (
                200,
                json!({"projects":[{},{},{}],"pagination":{"next":(!hobby).then_some(1)}}),
            ),
        ])
        .await;
        assert!(
            inspect_vercel(&m.client, Exit::Direct {}, &m.ep, "x", None)
                .await
                .unwrap_err()
                .1
                .contains("token")
        );
        let result = inspect_vercel(&m.client, Exit::Direct {}, &m.ep, TOKEN, None)
            .await
            .unwrap();
        assert_eq!(result["team"], "me");
        assert_eq!(result["plan"], plan);
        assert_eq!(result["projects"], 3);
        assert_eq!(result["projectsMore"], !hobby);
        if hobby {
            assert_eq!(
                result["limits"],
                json!({"regionsPerProject":1,"deploymentsPerDay":100,"projects":200})
            );
        } else {
            assert_eq!(result["limits"]["regionsPerProject"], 5);
            assert!(result["limits"]["projects"].is_null());
        }
        let log = m.take();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].headers["authorization"], format!("Bearer {TOKEN}"));
        assert!(log[1].uri.query().unwrap().contains("teamId=team_1"));
    }
}

fn worker_replies() -> Vec<(u16, Value)> {
    vec![
        (404, json!({})),
        (200, json!({"result":{"subdomain":"acme"}})),
        (200, json!({"success":true})),
        (200, json!({"success":true})),
    ]
}
impl Mock {
    async fn verifying(replies: Vec<(u16, Value)>) -> Self {
        let mut m = Self::new(replies).await;
        m.ep.verification_fixture = Some(format!("{}/ping", m.ep.vercel));
        m.ep.worker_streak = 4;
        m
    }
    async fn wait_for(&self, n: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while self.calls.lock().unwrap().len() < n {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
    }
}
#[tokio::test]
async fn worker_secret_binding_and_consecutive_status_checks() {
    let mut replies = worker_replies();
    for st in [200, 503, 200, 200, 200, 200] {
        replies.push((st, json!({})));
    }
    let m = Mock::verifying(replies).await;
    let res = m.deploy(input("cloudflare")).await.unwrap();
    assert!(res.reachable && !res.buffered);
    assert_eq!(res.only.as_deref(), Some("kilo"));
    assert_eq!(res.runtime, "cloudflare-worker");
    assert_eq!(res.url, "https://my-relay.acme.workers.dev");
    let log = m.take();
    assert_eq!(log.len(), 10);
    assert!(log.iter().all(|c| !c.uri.to_string().contains(TOKEN)));
    assert_eq!(log[2].method, Method::PUT);
    assert_eq!(
        log[2].uri.path(),
        format!(
            "/client/v4/accounts/{}/workers/scripts/my-relay",
            "a".repeat(32)
        )
    );
    assert_eq!(log[2].headers["authorization"], format!("Bearer {TOKEN}"));
    let form = std::str::from_utf8(&log[2].body).unwrap();
    let meta: Value = serde_json::from_str(
        form.lines()
            .find(|line| line.starts_with('{') && line.contains("main_module"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(meta["main_module"], "worker.js");
    assert_eq!(
        meta["bindings"],
        json!([{"type":"secret_text","name":"RELAY_TOKEN","text":res.access_token}])
    );
    assert!(form.contains("DEFAULT_HOSTS = '*'"));
    assert_eq!(form.matches(&res.access_token).count(), 1);
    assert!(log[3].uri.path().ends_with("/my-relay/subdomain"));
    assert_eq!(log[3].method, Method::POST);
    for ping in &log[4..] {
        assert_eq!(ping.headers["x-relay-key"], res.access_token);
        assert_eq!(ping.headers["x-relay-control"], "ping");
    }
}
#[tokio::test]
async fn deno_publish_poll_verify_and_delete() {
    let mut replies = vec![
        (404, json!({})),
        (200, json!({"id":"app_123"})),
        (200, json!({"id":"rev_1","status":"queued"})),
        (200, json!({"status":"succeeded"})),
    ];
    replies.extend(vec![(200, json!({})); 5]);
    let m = Mock::verifying(replies).await;
    let res = m
        .deploy(DeployInput {
            account_id: Some("my-org.deno.net".into()),
            ..input("deno")
        })
        .await
        .unwrap();
    assert!(res.reachable);
    assert_eq!(res.url, "https://my-relay.my-org.deno.net");
    assert_eq!(res.only.as_deref(), Some("kilo"));
    assert_eq!(res.account.as_deref(), Some("my-org"));
    assert_eq!(res.site_id.as_deref(), Some("app_123"));
    assert_eq!(res.runtime, "deno-deploy");
    remove_from_platform(
        &m.client,
        Exit::Direct {},
        &m.ep,
        "deno",
        TOKEN,
        &res.name,
        res.site_id.as_deref(),
        None,
        None,
    )
    .await
    .unwrap();
    let log = m.take();
    assert_eq!(log[2].uri.path(), "/v2/apps/app_123/deploy");
    let body = log[2].json();
    let code = body["assets"]["main.ts"]["content"].as_str().unwrap();
    assert!(code.contains(&res.access_token) && code.contains("x-relay-runtime"));
    assert_eq!(log[3].uri.path(), "/v2/revisions/rev_1");
    assert_eq!(log[8].method, Method::DELETE);
    assert_eq!(log[8].uri.path(), "/v2/apps/app_123");
}

#[tokio::test]
async fn cancellation_during_worker_ping_or_delay_cleans_up_once() {
    for status in [0, 503] {
        let mut replies = worker_replies();
        replies.extend([(status, json!({})), (200, json!({}))]);
        let mut m = Mock::verifying(replies).await;
        m.ep.verify_ms = 30000;
        let m = Arc::new(m);
        let task = tokio::spawn({
            let m = m.clone();
            async move { m.deploy(input("cloudflare")).await }
        });
        m.wait_for(5).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        m.wait_for(6).await;
        let log = m.take();
        assert_eq!(log.len(), 6);
        assert_eq!(log[4].uri.path(), "/ping");
        assert_eq!(log[5].method, Method::DELETE);
        assert_eq!(log[5].uri, log[2].uri);
    }
}
#[tokio::test]
async fn interrupted_upload_never_deletes_unconfirmed_resources() {
    for platform in ["vercel", "cloudflare"] {
        let mut replies = worker_replies();
        replies.truncate(if platform == "vercel" { 1 } else { 2 });
        replies.push((0, json!({})));
        let n = replies.len();
        let m = Arc::new(Mock::verifying(replies).await);
        let task = tokio::spawn({
            let m = m.clone();
            async move { m.deploy(input(platform)).await }
        });
        m.wait_for(n).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        let log = m.take();
        assert_eq!(log.len(), n);
        assert!(matches!(log[n - 1].method, Method::PUT | Method::POST));
        assert!(log.iter().all(|c| c.method != Method::DELETE));
    }
}

async fn admin(
    m: &Mock,
    state: &crate::gateway::native_server::StandaloneState,
    path: &str,
    data: Value,
    status: u16,
) -> Value {
    use crate::gateway::{native_net_misc_routes::try_handle, native_relay_deploy::TEST_ENDPOINTS};
    let response = TEST_ENDPOINTS
        .scope(
            m.ep.clone(),
            try_handle(
                state,
                &Method::POST,
                &format!("/admin/relays/{path}"),
                axum::body::Body::from(data.to_string()),
            ),
        )
        .await
        .unwrap();
    let code = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(code, status, "{doc}");
    assert!(!doc.to_string().contains(TOKEN));
    doc
}
#[tokio::test]
async fn relay_admin_tokens_are_opt_in_masked_reusable_and_revocable() {
    use crate::gateway::{admin_read::public_settings, native_mcp_http::tests::fixture};
    let (dir, state, _, _) = fixture().await;
    let load = || crate::storage::load_settings(dir.path()).unwrap();
    let regions = ["fra1", "iad1", "cdg1", "arn1", "dub1"];
    let mut replies = vec![];
    for region in regions {
        replies.extend([
            (404, json!({})),
            (
                200,
                json!({"readyState":"READY","alias":[format!("relay-{region}.vercel.app")]}),
            ),
            (200, json!({})),
        ]);
    }
    replies.extend([
        (
            200,
            json!({"teams":[{"id":"t1","slug":"me","billing":{"plan":"pro"}}]}),
        ),
        (200, json!({"projects":[]})),
    ]);
    let m = Mock::verifying(replies).await;
    for (index, region) in regions.iter().enumerate() {
        let mut request =
            json!({"platform":"vercel","region":region,"name":format!("relay-{region}")});
        if index < 2 {
            request["token"] = json!(TOKEN);
            request["remember"] = json!(index == 1);
        } else {
            request["useSaved"] = json!(true);
        }
        admin(&m, &state, "deploy", request, 200).await;
        let s = load();
        if index == 0 {
            assert!(s.get("deployTokens").is_none());
        } else {
            assert_eq!(s["deployTokens"]["vercel"], TOKEN);
            let shown = public_settings(&s);
            assert_eq!(shown["deployTokens"]["vercel"], "••••••••");
            assert!(!shown.to_string().contains(TOKEN));
            assert!(
                !String::from_utf8_lossy(
                    &std::fs::read(dir.path().join("settings.vault")).unwrap()
                )
                .contains(TOKEN)
            );
        }
    }
    let plan = admin(
        &m,
        &state,
        "inspect",
        json!({"platform":"vercel","useSaved":true}),
        200,
    )
    .await;
    assert_eq!(plan["plan"], "pro");
    let calls = m.take();
    assert_eq!(calls.len(), 17);
    for call in calls.iter().filter(|c| c.uri.path() != "/ping") {
        assert_eq!(call.headers["authorization"], format!("Bearer {TOKEN}"));
    }
    let settings = load();
    let routes = settings["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 5);
    let mut keys = std::collections::HashSet::new();
    for (r, region) in routes.iter().zip(regions) {
        assert_eq!(r["kind"], "relay");
        assert!(
            r["name"]
                .as_str()
                .unwrap()
                .starts_with(&format!("Vercel relay {region} "))
        );
        assert_eq!(r["url"], format!("https://relay-{region}.vercel.app"));
        assert!(keys.insert(r["token"].as_str().unwrap()));
    }
    admin(&m, &state, "token/forget", json!({"platform":42}), 400).await;
    assert_eq!(load()["deployTokens"]["vercel"], TOKEN);
    admin(&m, &state, "token/forget", json!({}), 200).await;
    assert!(load().get("deployTokens").is_none());
    assert!(public_settings(&load()).get("deployTokens").is_none());
    let err = admin(
        &m,
        &state,
        "deploy",
        json!({"platform":"vercel","useSaved":true}),
        400,
    )
    .await;
    assert!(err.to_string().contains("No Vercel token is saved"));
    assert!(m.take().is_empty());
}
#[tokio::test]
async fn rejected_platform_token_is_redacted_and_never_remembered() {
    let (dir, state, _, _) = crate::gateway::native_mcp_http::tests::fixture().await;
    let m = Mock::verifying(vec![
        (404, json!({})),
        (
            403,
            json!({"error":{"message":format!("Not authorized {TOKEN}")}}),
        ),
    ])
    .await;
    let err = admin(
        &m,
        &state,
        "deploy",
        json!({"platform":"vercel","token":TOKEN,"remember":true,"region":"fra1"}),
        400,
    )
    .await;
    assert!(err.to_string().contains("check the token"));
    assert!(
        crate::storage::load_settings(dir.path())
            .unwrap()
            .get("deployTokens")
            .is_none()
    );
}

#[path = "management_tests.rs"]
mod management_tests;
