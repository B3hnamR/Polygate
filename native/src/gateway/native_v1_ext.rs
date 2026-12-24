//! Native Rust handlers for `/v1/audio/transcriptions`, `/v1/deepai/*`,
//! `/v1/freebuff/*`, and `/v1/{,freebuff/}agent/turns`.
//! Every route requires a valid client API key (checked by `native_server.rs`).
use super::native_deepai_stream::{build_deepai_headers, deepai_model_url};
use super::native_freebuff_stream::normalize_codebuff_base;
use super::native_keys::ClientKey;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{HeaderMap, Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_AUDIO_BYTES: usize = 10 * 1024 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn err_resp(status: StatusCode, kind: &str, message: &str) -> Response {
    super::direct::json_response(
        status,
        json!({ "error": { "type": kind, "message": message } }),
    )
}

fn provider_exit(state:&StandaloneState,settings:&Value,kind:&str)->Result<(String,super::compatible_exit::Exit),String>{
    let p=settings["providers"].as_array().into_iter().flatten().find(|p|p["enabled"]==true&&(p["kind"]==kind||p["id"]==kind)).ok_or("No enabled provider")?;
    let mut config=p.clone();
    if config["routeId"].is_null()&&config["routes"].is_null(){config["routeId"]=settings[kind]["routeId"].clone();}
    super::native_route_plan::provider_exit(settings,&config,kind,&state.proxies,now_ms())
}

fn deepai_config(state: &StandaloneState,headers:&HeaderMap) -> Result<(Value, String, String, Vec<String>), Response> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if settings.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "gateway_paused",
            "Gateway is paused. Resume it in Polygate.",
        ));
    }
    let enabled = settings
        .get("providers")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|p| {
                (p.get("id").and_then(Value::as_str) == Some("deepai")
                    || p.get("kind").and_then(Value::as_str) == Some("deepai"))
                    && p.get("enabled").and_then(Value::as_bool).unwrap_or(false)
            })
        });
    if !enabled {
        return Err(err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "provider_unavailable",
            "DeepAI Code provider is disabled. Enable it in Providers.",
        ));
    }
    let group=headers.get("x-deepai-group").and_then(|v|v.to_str().ok()).unwrap_or("").trim();
    let keys: Vec<String> = settings
        .pointer("/deepai/accounts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                .filter(|a|super::deepai_service::in_group(a,group))
                .filter_map(|a| {
                    a.get("apiKey")
                        .or_else(|| a.get("accessToken"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    if keys.is_empty() {
        return Err(err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            "No DeepAI account configured. Sign in or add an API key in DeepAI.",
        ));
    }
    let base = settings
        .pointer("/deepai/origin")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or(&state.providers.deepai.base_url)
        .trim_end_matches('/')
        .to_owned();
    let lane = settings
        .pointer("/deepai/lane")
        .or_else(|| settings.pointer("/deepai/detectedLane"))
        .and_then(Value::as_str)
        .unwrap_or("9")
        .to_owned();
    Ok((settings, base, lane, keys))
}

fn freebuff_config(state: &StandaloneState) -> Result<(Value, String, String), Response> {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if settings.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "gateway_paused",
            "Gateway is paused. Resume it in Polygate.",
        ));
    }
    let enabled = settings
        .get("providers")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|p| {
                (p.get("id").and_then(Value::as_str) == Some("freebuff")
                    || p.get("kind").and_then(Value::as_str) == Some("freebuff"))
                    && p.get("enabled").and_then(Value::as_bool).unwrap_or(false)
            })
        });
    if !enabled {
        return Err(err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "provider_unavailable",
            "Freebuff provider is disabled",
        ));
    }
    let token = settings
        .pointer("/freebuff/accounts")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|a| {
                a.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                    && a.get("kind").and_then(Value::as_str).unwrap_or("bearer") == "bearer"
                    && a.get("token")
                        .or_else(|| a.get("accessToken"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
            })
        })
        .and_then(|a| a.get("token").or_else(|| a.get("accessToken")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let base = settings
        .pointer("/freebuff/baseUrl")
        .and_then(Value::as_str)
        .unwrap_or(&state.providers.freebuff.base_url);
    Ok((settings.clone(), normalize_codebuff_base(base), token))
}

fn freebuff_tool_endpoint(path: &str) -> Option<&'static str> {
    match path {
        "/v1/freebuff/tools/web-search" => Some("/api/v1/web-search"),
        "/v1/freebuff/tools/web-fetch" => Some("/api/v1/web-fetch"),
        "/v1/freebuff/tools/docs-search" => Some("/api/v1/docs-search"),
        "/v1/freebuff/tools/generate-image" => Some("/api/v1/generate-image"),
        "/v1/freebuff/title" => Some("/api/v1/freebuff/title"),
        "/v1/freebuff/quick-status" => Some("/api/v1/cloud/quick-status"),
        _ => None,
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    key: &ClientKey,
    body: Body,
) -> Result<Response, Body> {
    match (method, path) {
        (&Method::POST, "/v1/audio/transcriptions") => {
            Ok(handle_transcribe(state, headers, body).await)
        }
        (&Method::POST, "/v1/deepai/web_search") => {
            Ok(handle_deepai_json(state,headers, "/web_search", body).await)
        }
        (&Method::POST, "/v1/deepai/find_service") => {
            Ok(handle_deepai_json(state,headers, "/find_service", body).await)
        }
        (&Method::GET, "/v1/deepai/theos") => Ok(handle_deepai_get(state,headers, true).await),
        (&Method::GET, "/v1/deepai/usage") => Ok(handle_deepai_get(state,headers, false).await),
        (&Method::POST, "/v1/agent/turns" | "/v1/freebuff/agent/turns") => {
            Ok(handle_agent_turn(state, key, body).await)
        }
        (&Method::POST, p) if freebuff_tool_endpoint(p).is_some() => {
            let sub = freebuff_tool_endpoint(p).unwrap_or_default();
            Ok(handle_freebuff_tool(state, sub, body).await)
        }
        _ => Err(body),
    }
}

async fn handle_transcribe(state: &StandaloneState, headers: &HeaderMap, body: Body) -> Response {
    let (settings, base, _lane, keys) = match deepai_config(state,headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let ctype = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !ctype.to_ascii_lowercase().contains("multipart/form-data") {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "multipart/form-data request required",
        );
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_AUDIO_BYTES).await else {
        return err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "Request exceeds 10 MiB",
        );
    };
    let Ok((_,exit))=provider_exit(state,&settings,"deepai")
    else {
        return err_resp(StatusCode::BAD_GATEWAY, "route_unavailable", "Route unavailable");
    };
    let url = format!("{base}/speech_to_text");
    let mut last_status = StatusCode::BAD_GATEWAY;
    let mut last_msg = "Speech-to-text failed".to_owned();
    for api_key in keys.iter().take(3) {
        let Ok(req) = super::native_exit_resolver::request_for_exit(
            &state.backend.client,
            &exit,
            reqwest::Method::POST,
            &url,
        ) else {
            return err_resp(StatusCode::BAD_GATEWAY, "upstream_error", "Request build failed");
        };
        let resp = req
            .header("api-key", api_key)
            .header(header::CONTENT_TYPE, ctype)
            .timeout(Duration::from_secs(60))
            .body(bytes.clone())
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                let text = r.text().await.unwrap_or_default();
                let Ok(doc) = serde_json::from_str::<Value>(&text) else {
                    return err_resp(
                        StatusCode::BAD_GATEWAY,
                        "upstream_error",
                        "DeepAI transcription response was not valid JSON",
                    );
                };
                return super::direct::json_response(StatusCode::OK, doc);
            }
            Ok(r) => {
                let st = r.status();
                last_status = StatusCode::from_u16(st.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                last_msg = format!("Speech-to-text failed (HTTP {})", st.as_u16());
                if !matches!(st.as_u16(), 401 | 402 | 403 | 429 | 500..=599) {
                    return err_resp(last_status, "upstream_error", &last_msg);
                }
            }
            Err(e) => {
                last_msg = format!("Speech-to-text failed: {e}");
            }
        }
    }
    err_resp(last_status, "upstream_error", &last_msg)
}

async fn handle_deepai_json(state: &StandaloneState,headers:&HeaderMap, sub_path: &str, body: Body) -> Response {
    let (settings, base, lane, keys) = match deepai_config(state,headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok(bytes) = axum::body::to_bytes(body, MAX_JSON_BYTES).await else {
        return err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "Request exceeds 8 MiB",
        );
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "Invalid JSON object body",
        );
    };
    if !parsed.is_object() {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "JSON object body required",
        );
    }
    let Ok((_,exit))=provider_exit(state,&settings,"deepai")
    else {
        return err_resp(StatusCode::BAD_GATEWAY, "route_unavailable", "Route unavailable");
    };
    let url = deepai_model_url(&base, sub_path);
    let api_key = &keys[0];
    let hdrs = build_deepai_headers(api_key, &lane, None, None, None, None, false);
    let Ok(req) = super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &url,
    ) else {
        return err_resp(StatusCode::BAD_GATEWAY, "upstream_error", "Request build failed");
    };
    match req
        .headers(hdrs)
        .timeout(Duration::from_secs(30))
        .json(&parsed)
        .send()
        .await
    {
        Ok(r) => {
            let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let txt = r.text().await.unwrap_or_default();
            let val: Value = serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "raw": txt }));
            super::direct::json_response(st, val)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "upstream_error", &e.to_string()),
    }
}

async fn handle_deepai_get(state: &StandaloneState,headers:&HeaderMap, is_theos: bool) -> Response {
    let (settings, base, lane, keys) = match deepai_config(state,headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok((_,exit))=provider_exit(state,&settings,"deepai")
    else {
        return err_resp(StatusCode::BAD_GATEWAY, "route_unavailable", "Route unavailable");
    };
    let url = if is_theos {
        deepai_model_url(&base, "/theos")
    } else {
        format!("{base}/get_usage_summary")
    };
    let hdrs = build_deepai_headers(&keys[0], &lane, None, None, None, None, false);
    let Ok(req) = super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::GET,
        &url,
    ) else {
        return err_resp(StatusCode::BAD_GATEWAY, "upstream_error", "Request build failed");
    };
    match req.headers(hdrs).timeout(Duration::from_secs(20)).send().await {
        Ok(r) => {
            let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let txt = r.text().await.unwrap_or_default();
            let val: Value = serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "raw": txt }));
            super::direct::json_response(st, val)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "upstream_error", &e.to_string()),
    }
}

async fn handle_freebuff_tool(state: &StandaloneState, sub_path: &str, body: Body) -> Response {
    let (settings, base, token) = match freebuff_config(state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if token.is_empty() {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            "No enabled Freebuff bearer account available",
        );
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_JSON_BYTES).await else {
        return err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "Request exceeds 8 MiB",
        );
    };
    let parsed: Value = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) if v.is_object() => v,
            _ => {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "JSON object body required",
                );
            }
        }
    };
    let Ok((_,exit))=provider_exit(state,&settings,"freebuff")
    else {
        return err_resp(StatusCode::BAD_GATEWAY, "route_unavailable", "Route unavailable");
    };
    let url = format!("{base}{sub_path}");
    let Ok(req) = super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &url,
    ) else {
        return err_resp(StatusCode::BAD_GATEWAY, "upstream_error", "Request build failed");
    };
    match req
        .bearer_auth(&token)
        .header("x-codebuff-api-key", &token)
        .timeout(Duration::from_secs(30))
        .json(&parsed)
        .send()
        .await
    {
        Ok(r) => {
            let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let txt = r.text().await.unwrap_or_default();
            let val: Value = serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "raw": txt }));
            super::direct::json_response(st, val)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "upstream_error", &e.to_string()),
    }
}

async fn handle_agent_turn(state: &StandaloneState, key: &ClientKey, body: Body) -> Response {
    let (settings, base, token) = match freebuff_config(state) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let cfg = settings.pointer("/freebuff/workspace");
    if cfg.and_then(|c| c.get("enabled")).and_then(Value::as_bool) != Some(true) {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "workspace_disabled",
            "experimental workspace backend is disabled",
        );
    }
    let model = cfg
        .and_then(|c| c.get("model"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let full_model = format!("freebuff/{model}");
    if !key.may_use(&full_model, model) {
        return err_resp(
            StatusCode::FORBIDDEN,
            "permission_error",
            "This API key is not allowed to use that model",
        );
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_JSON_BYTES).await else {
        return err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "Request exceeds 8 MiB",
        );
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "JSON object required",
        );
    };
    let Some(obj) = doc.as_object() else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "JSON object required",
        );
    };
    let expected_ws = cfg
        .and_then(|c| c.get("workspaceId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "workspace_id" | "prompt" | "stream"))
        || obj.get("workspace_id").and_then(Value::as_str) != Some(expected_ws)
    {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "use the configured workspace_id, prompt and optional boolean stream only",
        );
    }
    let Some(prompt) = obj
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "prompt must be a non-empty string",
        );
    };
    if token.is_empty() {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "models_unavailable",
            "No enabled Freebuff bearer account available",
        );
    }
    let Ok((_,exit))=provider_exit(state,&settings,"freebuff")
    else {
        return err_resp(StatusCode::BAD_GATEWAY, "route_unavailable", "Route unavailable");
    };
    let url = format!("{base}/api/v1/agent-runs");
    let Ok(req) = super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &url,
    ) else {
        return err_resp(StatusCode::BAD_GATEWAY, "upstream_error", "Request build failed");
    };
    match req
        .bearer_auth(&token)
        .header("x-codebuff-api-key", &token)
        .timeout(Duration::from_secs(60))
        .json(&json!({ "workspaceId": expected_ws, "prompt": prompt, "model": model }))
        .send()
        .await
    {
        Ok(r) => {
            let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let txt = r.text().await.unwrap_or_default();
            let val: Value = serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "raw": txt }));
            super::direct::json_response(st, val)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "upstream_error", &e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::ModelRegistry;
    use crate::gateway::native_diagnostics::EventLogbook;
    use crate::gateway::native_keys::KeyGate;
    use crate::gateway::native_metrics::MetricsStore;
    use crate::gateway::provider_registry::ProviderRegistry;
    use crate::gateway::proxy_pool::ProxyPool;
    use crate::gateway::route_selector::RouteSelector;
    use axum::{Router, routing::{get, post}};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn forwards_deepai_and_freebuff_v1_extensions_and_gates_workspace() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/deepai_code/theos",
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["api-key"], "da-key");
                    axum::Json(json!({ "balance": "12" }))
                }),
            )
            .route(
                "/api/v1/freebuff/title",
                post(|headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer fb-key");
                    axum::Json(json!({ "title": "demo" }))
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        crate::storage::prepare(&state_dir).await.unwrap();
        let base = format!("http://{addr}");
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "providers": [
                    { "id": "deepai", "kind": "deepai", "enabled": true },
                    { "id": "freebuff", "kind": "freebuff", "enabled": true }
                ],
                "routes": [{ "id": "direct", "kind": "direct", "enabled": true }],
                "deepai": { "origin": base, "accounts": [{ "id": "d1", "apiKey": "da-key", "enabled": true }] },
                "freebuff": { "baseUrl": base, "accounts": [{ "id": "f1", "kind": "bearer", "token": "fb-key", "enabled": true }] }
            }),
        )
        .unwrap();
        let backend = crate::gateway::http::Backend {
            address: "127.0.0.1:0".into(),
            projection: "p".into(),
            input_secret: "s".into(),
            admin_token: "adm".into(),
            state_dir,
            started: std::time::Instant::now(),
            db: crate::analytics::open(dir.path()).await.unwrap(),
            url: "http://127.0.0.1:0".into(),
            client: reqwest::Client::new(),
        };
        let state = StandaloneState {
            backend,
            session_key: [0x11u8; 32],
            login_gate: Arc::new(Mutex::new(crate::gateway::dashboard_auth::LoginGate::default())),
            providers: Arc::new(ProviderRegistry::default()),
            models: Arc::new(ModelRegistry::default()),
            selector: Arc::new(RouteSelector::default()),
            mcp: Arc::new(crate::gateway::mcp_hub::McpHub::default()),
            agent: Arc::new(Mutex::new(
                crate::gateway::agent_journal::AgentJournal::open(dir.path()).unwrap(),
            )),
            proxies: ProxyPool::default(),
            relays: crate::gateway::native_relay::RelayPool::default(),
            events: EventLogbook::default(),
            metrics: MetricsStore::default(),
            notifier: crate::gateway::native_notifications::Notifier::default(),
            captcha_cards: crate::gateway::native_captcha_cards::CaptchaCardHub::default(),
            zai_generator: crate::gateway::native_zai_generator::ZaiGeneratorHub::default(),
            keys: KeyGate::default(),
        };
        let key = ClientKey::read(&json!({ "id": "k1", "value": "pg-test" }));

        let theos = try_handle(&state, &Method::GET, "/v1/deepai/theos", &HeaderMap::new(), &key, Body::empty())
            .await
            .unwrap();
        assert_eq!(theos.status(), StatusCode::OK);
        let theos_json: Value = serde_json::from_slice(&axum::body::to_bytes(theos.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(theos_json["balance"], "12");

        let title = try_handle(&state, &Method::POST, "/v1/freebuff/title", &HeaderMap::new(), &key, Body::from("{}"))
            .await
            .unwrap();
        assert_eq!(title.status(), StatusCode::OK);
        let title_json: Value = serde_json::from_slice(&axum::body::to_bytes(title.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(title_json["title"], "demo");

        let ws = try_handle(&state, &Method::POST, "/v1/agent/turns", &HeaderMap::new(), &key, Body::from("{}"))
            .await
            .unwrap();
        assert_eq!(ws.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
