//! Runs the real native router against a loopback provider, once per client
//! protocol and per provider path, with synthetic accounts and models only.
use super::http::Backend;
use super::model_registry::{ModelRecord, ModelRegistry, ModelState};
use super::native_server::{self, StandaloneState};
use super::opencode_service::ServiceConfig;
use super::provider_registry::ProviderRegistry;
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::io::Read as _;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

type Requests = Arc<Mutex<Vec<Value>>>;

fn sse(chunks: &[Value]) -> Response {
    let mut out: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    out.push_str("data: [DONE]\n\n");
    ([(header::CONTENT_TYPE, "text/event-stream")], out).into_response()
}

/// Calls the first offered tool, or answers in text when there is none.
fn provider(headers: &HeaderMap, bytes: &Bytes, seen: &Requests) -> Response {
    for name in ["x-pg-projection","x-pg-input","x-pg-reply","x-synthetic-private"] {
        assert!(!headers.contains_key(name), "forwarded private header {name}");
    }
    let mut plain = Vec::new();
    if headers.contains_key(header::CONTENT_ENCODING) {
        flate2::read::GzDecoder::new(bytes.as_ref())
            .read_to_end(&mut plain)
            .unwrap();
    } else {
        plain.extend_from_slice(bytes);
    }
    let body: Value = serde_json::from_slice(&plain).unwrap();
    seen.lock().unwrap().push(body.clone());
    assert_eq!(body["stream"], true);
    if body["messages"][0]["content"] == "retry-auth-fixture" {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer synthetic-retry");
        assert_eq!(body["model"], "reduce");
    }
    match body["messages"][0]["content"].as_str() {
        Some("kilo-anonymous") => assert!(!headers.contains_key(header::AUTHORIZATION)),
        Some("kilo-saved") => assert_eq!(headers[header::AUTHORIZATION], "Bearer saved-fixture"),
        Some("kilo-gone") => return (StatusCode::UNAUTHORIZED, axum::Json(json!({"error":{"code":"PAID_MODEL_AUTH_REQUIRED"}}))).into_response(),
        Some("kilo-busy") => return (StatusCode::TOO_MANY_REQUESTS, axum::Json(json!({"error":{"message":"temporarily rate-limited upstream"}}))).into_response(),
        _ => {}
    }
    let usage =
        json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":6,"total_tokens":17}});
    if body["model"] == "text" && let Some(scenario) = body["messages"][0]["content"].as_str().and_then(|v| v.strip_prefix("meter/")) {
        return metering_fixture::reply(scenario);
    }
    if body["model"]=="text" && let Some(scenario)=body["messages"][0]["content"].as_str().and_then(|v|v.strip_prefix("wire/")) {
        return tool_wire_tests::answer(scenario);
    }
    if body["model"]=="text" {
        let prompt=body["messages"][0]["content"].as_str().unwrap_or_default();
        let limit=body["max_completion_tokens"].as_u64().or_else(||body["max_tokens"].as_u64()).unwrap_or_default();
        let reason=match prompt {
            "limit/unnamed" if limit>8192 => Some("max_tokens too large"),
            "limit/named" if limit>16384 => Some("This model supports at most 16384 completion tokens"),
            "limit/mixed" if limit>4096 => Some("max_completion_tokens maximum is 4096"),
            "limit/role" => Some("messages: invalid role"),
            _ => None,
        };
        if let Some(message)=reason {
            return (StatusCode::BAD_REQUEST,axum::Json(json!({"error":{"message":message}}))).into_response();
        }
    }
    match body["model"].as_str().unwrap() {
        "blocked" => (StatusCode::FORBIDDEN, "refused").into_response(),
        "model-only" => (StatusCode::TOO_MANY_REQUESTS,axum::Json(json!({"error":{"scope":"model"}}))).into_response(),
        "unknown-limit" => (StatusCode::TOO_MANY_REQUESTS,"busy").into_response(),
        "drip" | "stall" => {
            use futures_util::StreamExt;
            let stall = body["model"] == "stall";
            let chunks = futures_util::stream::iter(0..6).then(move |index| async move {
                if stall && index > 0 {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                let finish = (index == 5).then_some("stop");
                let chunk = json!({"choices":[{"index":0,"delta":{"content":format!("part {index}")},"finish_reason":finish}]});
                Ok::<_, std::io::Error>(format!("data: {chunk}\n\n"))
            });
            ([(header::CONTENT_TYPE, "text/event-stream")], axum::body::Body::from_stream(chunks)).into_response()
        }
        "gone" => (StatusCode::NOT_FOUND,"gone").into_response(),
        "unsafe" => sse(&[
            json!({"choices":[{"index":0,"delta":{"content":"ok"}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1e100,"completion_tokens":1e100}}),
        ]),
        "large" => sse(&[
            json!({"choices":[{"index":0,"delta":{"content":"x".repeat(400)}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        ]),
        "pending" => {
            use futures_util::{StreamExt,stream};
            let first = json!({"choices":[{"index":0,"delta":{"content":"partial"}}]});
            let body = stream::once(async move {
                Ok::<_,std::convert::Infallible>(format!("data: {first}\n\n"))
            }).chain(stream::pending());
            ([(header::CONTENT_TYPE, "text/event-stream")], axum::body::Body::from_stream(body)).into_response()
        }
        "pair" => sse(&[
            json!({"choices":[{"index":0,"delta":{"content":"one"}},{"index":1,"delta":{"content":"two"}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"},{"index":1,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":4}}),
        ]),
        "temporary" => (StatusCode::SERVICE_UNAVAILABLE, r#"{"error":{"message":"temporary"}}"#).into_response(),
        "busy" => (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"slow down"}}"#,
        )
            .into_response(),
        "reduce" | "repeat" | "denied" if body["model"] != "reduce"
            || body["max_tokens"] == 9000 || body["max_completion_tokens"] == 9000 => {
            let message = if body["model"] == "denied" {
                "unsupported parameter max_tokens"
            } else {
                "max_completion_tokens maximum is 8192"
            };
            let input = if body["messages"][0]["content"] == "exhaust" {9498} else {60};
            (StatusCode::BAD_REQUEST, axum::Json(json!({
                "error":{"message":message},
                "usage":{"prompt_tokens":input,"completion_tokens":2}
            }))).into_response()
        }
        "recover" if seen.lock().unwrap().len() == 1 => {
            (StatusCode::SERVICE_UNAVAILABLE, "Bearer upstream-secret").into_response()
        }
        "crlf" | "cut" => {
            let frame = json!({"choices":[{"index":0,"delta":{"content":"partial"}}]});
            let end = if body["model"] == "crlf" { "data: [DONE]\r\n\r\n" } else { "" };
            ([(header::CONTENT_TYPE, "text/event-stream")], format!("data: {frame}\r\n\r\n{end}")).into_response()
        }
        "text" | "reduce" | "recover" => sse(&[
            json!({"id":"chatcmpl-1","choices":[{"index":0,"delta":{"content":"hello"}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            usage,
        ]),
        _ => {
            let name = body["tools"][0]["function"]["name"].clone();
            sse(&[
                json!({"id":"chatcmpl-2","choices":[{"index":0,"delta":{"tool_calls":[
                    {"index":0,"id":"call_9","type":"function","function":{"name":name,"arguments":""}}]}}]}),
                json!({"choices":[{"index":0,"delta":{"tool_calls":[
                    {"index":0,"function":{"arguments":"{\"path\":\"a.txt\"}"}}]}}]}),
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
                usage,
            ])
        }
    }
}

pub(super) const SECRET: &str = "pg_synthetic";

pub(super) struct Fixture {
    pub state: StandaloneState,
    pub base: String,
    pub state_dir: std::path::PathBuf,
    pub keys: super::native_keys::KeyGate,
    metrics: super::native_metrics::MetricsStore,
    models: Arc<ModelRegistry>,
    seen: Requests,
    pub client: reqwest::Client,
    _dir: tempfile::TempDir,
}

impl Fixture {
    pub async fn send(&self, path: &str, body: Value) -> (u16, String) {
        let url = format!("{}{path}", self.base);
        let reply = self.client.post(url).json(&body).send().await.unwrap();
        let status = reply.status().as_u16();
        (status, reply.text().await.unwrap())
    }
    pub async fn json(&self, path: &str, body: Value) -> Value {
        let (status, text) = self.send(path, body).await;
        assert_eq!(status, 200, "{text}");
        serde_json::from_str(&text).unwrap()
    }
    pub(super) fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
    pub(super) fn call_count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
    pub(super) fn last(&self) -> Value {
        self.seen.lock().unwrap().last().unwrap().clone()
    }
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{address}")
}

pub(super) async fn fixture() -> Fixture {
    fixture_with_pause(None).await
}

type Pause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

pub(super) async fn fixture_with_pause(pause: Option<Pause>) -> Fixture {
    fixture_with_response(pause, None).await
}

async fn fixture_with_response(pause: Option<Pause>, responses: Option<String>) -> Fixture {
    let use_responses = responses.is_some();
    let pause = Arc::new(Mutex::new(pause));
    let seen = Requests::default();
    let log = seen.clone();
    let handler = post(move |headers: HeaderMap, bytes: Bytes| async move {
        let response = provider(&headers, &bytes, &log);
        let first = pause.lock().unwrap().take();
        if let Some((started, release)) = first {
            let _ = started.send(());
            let _ = release.await;
        }
        response
    });
    let up = serve(
        Router::new()
            .route("/v1/chat/completions", handler)
            .route(
                "/v1/responses",
                post(move || async move {
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        responses.unwrap(),
                    )
                }),
            )
            .route(
                "/api/desktop-sessions",
                post(|| async {
                    axum::Json(json!({
                        "session_id": "sess-test",
                        "access_token": "maas-tok",
                        "ttl_ms": 7_200_000
                    }))
                }),
            ),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("vault.key"), [0x55u8; 32]).unwrap();
    let settings = json!({
        "enabled": true, "routeId": "direct", "strategy": "single",
        "keys": [{ "id": "k", "name": "Test client", "value": SECRET, "enabled": true }],
        "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
        "providers": [
            { "id": "oa", "kind": "openai", "enabled": true, "baseUrl": format!("{up}/v1") },
            { "id": "qwenwork", "kind": "qwenwork", "enabled": true },
            { "id": "opencode", "kind": "free", "enabled": true }
        ],
        "qwenwork": { "accounts": [{ "id": "synthetic", "token": "synthetic-token" }] }
    });
    crate::storage::save_settings(&state_dir, settings.clone()).unwrap();

    let cache = state_dir.join("opencode-identity.json");
    let mut identity = json!({ "version": "2.6.6", "userAgent": "opencode/latest/2.6.6/cli",
        "chatUrl": format!("{up}/v1/chat/completions"), "responsesUrl": null, "modelsUrl": null });
    if use_responses {
        identity["responsesUrl"] = json!(format!("{up}/v1/responses"));
        identity["models"] = json!({"tool":{"id":"tool","free":true,"recommendedApi":"responses"}});
    }
    std::fs::write(&cache, identity.to_string()).unwrap();
    let mut providers = ProviderRegistry::new(ServiceConfig {
        cache_file: Some(cache),
        ..Default::default()
    });
    let snap = providers.opencode.snapshot();
    assert_eq!(snap.chat_url, Some(format!("{up}/v1/chat/completions")));
    if use_responses {
        assert_eq!(snap.responses_url, Some(format!("{up}/v1/responses")));
        assert_eq!(
            snap.model_facts("tool").unwrap().recommended_api.as_deref(),
            Some("responses")
        );
    }
    Arc::get_mut(&mut providers.qwenwork).unwrap().base_url = up;
    super::account_store::sync_into_pool(&settings, "qwenwork", &providers.qwenwork.pool);

    let models = ModelRegistry::default();
    let ids = [
        "oa/text",
        "oa/bounded",
        "oa/tool",
        "oa/busy",
        "oa/temporary",
        "oa/unsafe",
        "oa/large",
        "oa/pending",
        "oa/pair",
        "oa/reduce",
        "oa/denied",
        "oa/repeat",
        "oa/cut",
        "oa/recover",
        "oa/crlf",
        "qwenwork/tool",
        "opencode/tool",
    ];
    for id in ids {
        let (provider, upstream) = id.split_once('/').unwrap();
        models.upsert(ModelRecord {
            id: id.into(),
            provider_id: provider.into(),
            upstream_id: if id == "oa/bounded" { "text" } else { upstream }.into(),
            output: match id { "oa/bounded" => 256, "oa/temporary" => 512, _ => 0 },
            state: ModelState::Available,
            tools: true,
            ..Default::default()
        });
    }
    let keys = super::native_keys::KeyGate::default();
    let state = StandaloneState {
        backend: Backend {
            address: "127.0.0.1:0".into(),
            input_secret: "s".into(),
            projection: "p".into(),
            admin_token: "synthetic".into(),
            state_dir: state_dir.clone(),
            started: std::time::Instant::now(),
            db: sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap(),
            url: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
        },
        session_key: [0x33u8; 32],
        login_gate: Default::default(),
        models: Arc::new(models),
        selector: Default::default(),
        providers: Arc::new(providers),
        mcp: Default::default(),
        events: Default::default(),
        metrics: Default::default(),
        notifier: Default::default(),
        proxies: Default::default(),
        relays: Default::default(),
        captcha_cards: Default::default(),
        zai_generator: Default::default(),
        keys: keys.clone(),
    };
    let headers = HeaderMap::from_iter([(
        header::AUTHORIZATION,
        format!("Bearer {SECRET}").parse().unwrap(),
    )]);
    Fixture {
        state: state.clone(),
        metrics: state.metrics.clone(),
        models: state.models.clone(),
        base: serve(native_server::router(state)).await,
        seen,
        client: reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .unwrap(),
        state_dir,
        keys,
        _dir: dir,
    }
}

/// The shape of a coding client's second turn: system prompt, an earlier tool
/// call with its result, and a tool named like one OpenCode reserves.
fn anthropic(model: &str, stream: bool) -> Value {
    json!({ "model": model, "max_tokens": 64, "stream": stream,
        "system": [{ "type": "text", "text": "Be brief." }],
        "tools": [{ "name": "read", "description": "Mine", "input_schema": { "type": "object" } }],
        "messages": [
            { "role": "user", "content": "open it" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "toolu_1", "name": "read", "input": { "path": "b" } }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "missing" }] }
        ]
    })
}

#[tokio::test]
async fn anthropic_requests_keep_system_tools_and_results() {
    let f = fixture().await;
    let data = f.json("/v1/messages", anthropic("oa/tool", false)).await;
    assert_eq!(data["type"], "message");
    assert_eq!(data["stop_reason"], "tool_use");
    assert_eq!(data["content"][0]["type"], "tool_use");
    assert_eq!(data["content"][0]["input"], json!({ "path": "a.txt" }));
    assert_eq!(
        data["usage"],
        json!({ "input_tokens": 11, "output_tokens": 6 })
    );

    let sent = f.last();
    assert_eq!(
        sent["messages"][0],
        json!({ "role": "system", "content": "Be brief." })
    );
    assert_eq!(
        sent["messages"][2]["tool_calls"][0]["function"]["name"],
        "read"
    );
    assert_eq!(sent["messages"][3]["role"], "tool");
    assert_eq!(sent["tools"][0]["function"]["parameters"]["type"], "object");
}

#[tokio::test]
async fn every_provider_path_streams_anthropic_tool_use() {
    let f = fixture().await;
    for model in ["oa/tool", "qwenwork/tool", "opencode/tool"] {
        let (status, out) = f.send("/v1/messages", anthropic(model, true)).await;
        assert_eq!(status, 200, "{model}: {out}");
        assert!(out.contains("event: message_start"), "{model}: {out}");
        assert!(out.contains(r#""name":"read""#), "{model}: {out}");
        assert!(
            out.contains("input_json_delta") && out.contains("a.txt"),
            "{model}"
        );
        assert!(out.contains("event: message_stop"), "{model}");
        assert!(!out.contains("read_client"), "{model}: {out}");
    }
    // OpenCode reserves `read`, so history must use the same renamed tool.
    let sent = f.last();
    let past = sent["messages"].as_array().unwrap().iter();
    let call = past
        .filter_map(|m| m["tool_calls"][0]["function"]["name"].as_str())
        .next();
    assert_eq!(call, Some("read_client"));
}

#[tokio::test]
async fn responses_clients_get_function_calls_and_lifecycle_events() {
    let f = fixture().await;
    let body = |stream| {
        json!({ "model": "oa/tool", "stream": stream, "instructions": "Be brief.",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "go" }] }],
            "tools": [{ "type": "function", "name": "shell", "parameters": { "type": "object" } }] })
    };
    let data = f.json("/v1/responses", body(false)).await;
    assert_eq!(data["output"][0]["type"], "function_call");
    assert_eq!(data["output"][0]["call_id"], "call_9");
    assert_eq!(data["output"][0]["name"], "shell");

    let (_, out) = f.send("/v1/responses", body(true)).await;
    for event in [
        "response.created",
        "response.function_call_arguments.delta",
        "response.completed",
    ] {
        assert!(out.contains(&format!("event: {event}\n")), "{event}: {out}");
    }
    let (status, out) = f
        .send(
            "/v1/responses",
            json!({ "model": "oa/text", "input": "x", "previous_response_id": "r" }),
        )
        .await;
    assert!(status == 400 && out.contains("unsupported_parameter"));
}

#[tokio::test]
async fn chat_and_completions_clients_stream_or_collect() {
    let f = fixture().await;
    let ask = json!([{ "role": "user", "content": "hi" }]);
    let data = f
        .json(
            "/v1/chat/completions",
            json!({ "model": "oa/text", "messages": ask }),
        )
        .await;
    assert_eq!(data["choices"][0]["message"]["content"], "hello");
    assert_eq!(data["model"], "oa/text");

    let tools = json!([{ "type": "function", "function": { "name": "read", "parameters": { "type": "object" } } }]);
    for model in ["qwenwork/tool", "opencode/tool"] {
        let body = json!({ "model": model, "messages": ask, "tools": tools });
        let data = f.json("/v1/chat/completions", body).await;
        let choice = &data["choices"][0];
        assert_eq!(choice["finish_reason"], "tool_calls", "{model}");
        assert_eq!(
            choice["message"]["tool_calls"][0]["function"]["name"], "read",
            "{model}"
        );
    }
    let (_, out) = f
        .send(
            "/v1/completions",
            json!({ "model": "oa/text", "prompt": "hi", "stream": true }),
        )
        .await;
    assert!(out.contains(r#""object":"text_completion""#) && out.contains(r#""text":"hello""#));
    assert!(out.ends_with("data: [DONE]\n\n"));
}

#[tokio::test]
async fn failures_keep_their_status_and_use_the_clients_error_shape() {
    let f = fixture().await;
    let (status, out) = f.send("/v1/messages", anthropic("oa/busy", true)).await;
    let error: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((status, &error["type"]), (429, &json!("error")));
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("slow down")
    );

    let (status, out) = f
        .send(
            "/v1/messages",
            json!({ "model": "oa/text", "messages": [] }),
        )
        .await;
    assert!(status == 400 && out.contains("non-empty"));
}

#[tokio::test]
async fn streamed_answers_are_metered() {
    let f = fixture().await;
    f.send("/v1/messages", anthropic("oa/tool", true)).await;
    let reply = f
        .client
        .get(format!("{}/admin/metrics", f.base))
        .bearer_auth("synthetic");
    let data: Value = reply.send().await.unwrap().json().await.unwrap();
    assert_eq!(data["requests"], 1);
    assert_eq!(
        (&data["inputTokens"], &data["outputTokens"]),
        (&json!(11), &json!(6))
    );
}

#[path = "core_http_tests.rs"]
mod core_http_tests;

#[tokio::test]
async fn responses_upstream_requires_a_terminal_for_stream_and_collection() {
    let mut failures = Vec::new();
    for stream in [false, true] {
        for kind in [
            "empty",
            "partial",
            "done-only",
            "completed",
            "incomplete",
            "failed",
        ] {
            let frame = |value: Value| format!("data: {value}\n\n");
            let mut input = match kind {
                "empty" => String::new(),
                "done-only" => "data: [DONE]\n\n".to_string(),
                _ => frame(json!({"type":"response.output_text.delta","delta":"partial"})),
            };
            match kind {
                "completed" => {
                    input += &frame(
                        json!({"type":"response.completed","response":{"status":"completed"}}),
                    )
                }
                "incomplete" => {
                    input += &frame(
                        json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"}}}),
                    )
                }
                "failed" => {
                    input += &frame(
                        json!({"type":"response.failed","response":{"error":{"message":"provider failed"}}}),
                    )
                }
                _ => {}
            }
            let f = fixture_with_response(None, Some(input)).await;
            let (status,out)=f.send("/v1/chat/completions",json!({"model":"opencode/tool","stream":stream,"messages":[{"role":"user","content":"test"}]})).await;
            let ok = match kind {
                "completed" => status == 200 && out.contains(r#""finish_reason":"stop""#),
                "incomplete" => {
                    status == 200 && out.contains(r#""finish_reason":"content_filter""#)
                }
                _ => {
                    out.contains(r#""error""#)
                        && !out.contains(r#""finish_reason":"stop""#)
                        && ((stream && !matches!(kind, "empty" | "done-only")) || status == 502)
                }
            };
            if !ok {
                failures.push((
                    stream,
                    kind,
                    status,
                    out.chars().take(180).collect::<String>(),
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[path = "activity_protocol_tests.rs"]
mod activity_protocol_tests;

#[path = "metering_fixture.rs"]
mod metering_fixture;

#[path = "capability_selection_tests.rs"]
mod capability_selection_tests;

#[path = "pool_protocol_tests.rs"]
mod pool_protocol_tests;

#[path = "tool_wire_tests.rs"]
mod tool_wire_tests;

#[path = "chain_tests.rs"]
mod chain_tests;

#[tokio::test]
async fn retired_projection_headers_never_authorize_or_change_public_protocols() {
    let f=fixture().await;
    for (path,event) in [
        ("chat/completions","[DONE]"),("completions","[DONE]"),
        ("messages","message_start"),("responses","response.created")
    ]{
        let request=||f.client.post(format!("{}/v1/{path}",f.base))
            .header("x-pg-projection","p").header("x-pg-input","s")
            .header("x-synthetic-private","private");
        let body=|stream|json!({"model":"oa/text","prompt":"hi","input":"hi","stream":stream,"max_tokens":50,"messages":[{"role":"user","content":"hi"}]});
        let before=f.call_count();
        let denied=request().bearer_auth("invalid").json(&body(false)).send().await.unwrap();
        assert_eq!(denied.status(),401);
        assert!(!denied.headers().contains_key("x-pg-reply"));
        assert_eq!(f.call_count(),before);
        for stream in [false,true] {
            let r=request().json(&body(stream)).send().await.unwrap();
            assert_eq!(r.status(),200,"{path}");
            assert_eq!(r.headers()["x-polygate-model"],"oa/text");
            assert!(!r.headers().contains_key("x-pg-reply"));
            let wire=r.text().await.unwrap();
            assert!(wire.contains("hello"),"{wire}");
            if stream {assert!(wire.contains(event),"{wire}");}
            else {
                let plain:Value=serde_json::from_str(&wire).unwrap();
                assert!(plain.get("chat").is_none());
                assert_eq!(plain["model"],"oa/text");
            }
        }
        assert_eq!(before+2,f.call_count());
    }
    let before=f.call_count();
    let (status,_)=f.send("/v1/completions",json!({"model":"oa/text","prompt":"a".repeat(8*1024*1024)})).await;
    assert_eq!(status,413);
    assert_eq!(f.call_count(),before);
    let r=f.client.post(format!("{}/v1/messages",f.base)).header("x-pg-projection","p")
        .json(&anthropic("oa/denied",false)).send().await.unwrap();
    assert_eq!(r.status(),400);
    assert!(!r.headers().contains_key("x-pg-reply"));
    assert_eq!(r.json::<Value>().await.unwrap()["type"],"error");
}

#[path = "kilo_parity_tests.rs"]
mod kilo_parity_tests;
